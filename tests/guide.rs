//! The next step (next), the steps of a phase (help <phase>), queue and events.
//! next: put a throwaway ledger in each state and check the output for each role from a table.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::process::Command;

use banto_cli::names;
use common::*;

fn now() -> i64 {
    banto_cli::timefmt::now_ms()
}

fn out_next(c: &mut Command) -> Out {
    let o = run(c.arg("next"), None);
    o.ok();
    o
}

fn first_line(o: &Out) -> &str {
    o.stdout.lines().next().unwrap_or("")
}

fn last_line(o: &Out) -> &str {
    o.stdout.lines().last().unwrap_or("")
}

/// Makes the job kind repo (with an integration branch). seed-job defaults to scratch, and scratch does not merge
fn as_repo(s: &Sandbox) {
    s.db()
        .execute(
            "UPDATE jobs SET kind='repo', repo='/nonexistent/repo', branch='bnt/x', base='main' WHERE name=?1",
            [JOB],
        )
        .unwrap();
}

/// Writes a task to the ledger directly (worker, report and verify are other workers' jobs, so the columns are set directly)
fn add_task(s: &Sandbox, task: &str, wave: i64, review: bool) {
    s.db()
        .execute(
            "INSERT INTO tasks(job, task, wave, verify, review) VALUES (?1, ?2, ?3, 'mise run ci', ?4)",
            rusqlite::params![JOB, task, wave, review as i64],
        )
        .unwrap();
}

fn set_task(s: &Sandbox, task: &str, set: &str) {
    s.db()
        .execute(
            &format!("UPDATE tasks SET {set} WHERE job=?1 AND task=?2"),
            [JOB, task],
        )
        .unwrap();
}

/// A message that was read (read_at set)
fn read_message(
    s: &Sandbox,
    kind: &str,
    sender: &str,
    recipient: &str,
    body: &str,
    at: i64,
) -> i64 {
    let id = s.insert_message_at(kind, sender, recipient, body, at);
    s.db()
        .execute(
            "UPDATE messages SET read_at=?2, done_at=?2 WHERE id=?1",
            rusqlite::params![id, at + 1],
        )
        .unwrap();
    id
}

/// Writes a verify run (the seq of the verify-start event) directly. `rc` None means it is running
fn verify_run(s: &Sandbox, task: &str, rc: Option<i64>, at: i64) {
    let db = s.db();
    db.execute(
        "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', ?3)",
        rusqlite::params![
            at,
            JOB,
            serde_json::json!({"op": "verify-start", "task": task}).to_string()
        ],
    )
    .unwrap();
    let run = db.last_insert_rowid();
    if let Some(rc) = rc {
        db.execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'bnt', 'note', ?3)",
            rusqlite::params![
                at + 1,
                JOB,
                serde_json::json!({"op": "verify-done", "task": task, "run": run, "rc": rc, "head": "abc"}).to_string()
            ],
        )
        .unwrap();
        db.execute(
            "UPDATE tasks SET verify_rc=?3, verify_head='abc' WHERE job=?1 AND task=?2",
            rusqlite::params![JOB, task, rc],
        )
        .unwrap();
    }
}

/// The worker's report came and was read, then verify ended (rc)
fn reported_and_verified(s: &Sandbox, task: &str, rc: i64, at: i64) {
    set_task(s, task, &format!("worker='{task}-worker'"));
    read_message(
        s,
        "report",
        &format!("worker:{task}"),
        "lead",
        "STATUS: DONE",
        at,
    );
    verify_run(s, task, Some(rc), at + 10);
}

/// The reviewer was launched (the same form as the events op=reviewer of workers.rs)
fn reviewer_started(s: &Sandbox, task: &str, at: i64) {
    s.db()
        .execute(
            "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', ?3)",
            rusqlite::params![
                at,
                JOB,
                serde_json::json!({"op": "reviewer", "task": task, "term": "x-a-reviewer", "model": "opus"})
                    .to_string()
            ],
        )
        .unwrap();
}

// ---------------------------------------------------------------- help

/// The read-only JSON of the banto's guide (status, show, queue list) names only options that help and the code have
#[test]
fn banto_doc_json_commands_match_help_and_run() {
    let s = Sandbox::new();
    let doc = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("share/docs/banto.md"),
    )
    .unwrap();
    let start = doc
        .find("read-only JSON")
        .expect("banto.md has the read-only JSON section");
    let block: String = doc[start..]
        .lines()
        .skip(1)
        .take_while(|l| l.starts_with("  - "))
        .collect::<Vec<_>>()
        .join("\n");
    for w in [
        "bnt status --json --all --no-hc",
        "bnt show <job> --json",
        "bnt show <message ID> --json",
        "bnt queue list --json",
    ] {
        assert!(
            block.contains(w),
            "{w} in the JSON section of banto.md: {block}"
        );
    }
    let h = run(s.cmd().arg("help"), None);
    h.ok();
    let mut opts: Vec<&str> = block
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|t| t.starts_with("--") && t.len() > 2)
        .collect();
    opts.sort();
    opts.dedup();
    assert!(opts.len() >= 5, "{opts:?}");
    for o in &opts {
        assert!(h.stdout.contains(o), "{o} not in help: {}", h.stdout);
    }
    // the written combinations pass as they are
    for args in [
        &["status", "--json", "--all", "--no-hc"][..],
        &[
            "status",
            "--json",
            "--all",
            "--done-since",
            "0",
            "--with-body",
            "--no-hc",
        ][..],
        &["queue", "list", "--json"][..],
        &["queue", "list", "--json", "--all"][..],
    ] {
        run(s.cmd().args(args), None).ok();
    }
}

/// The rollback steps that `bnt help stuck` and the banto's guide send the banto to (with cat) are in a guide that is
/// shipped, so they can be read when bnt itself is broken.
#[test]
fn stuck_help_and_banto_doc_point_to_a_shipped_recovery_guide() {
    let s = Sandbox::new();
    let h = run(s.cmd().args(["help", "stuck"]), None);
    h.ok();
    let named = |text: &str| -> Option<String> {
        let at = text.find("cat ~/.local/share/banto/")? + "cat ~/.local/share/banto/".len();
        Some(
            text[at..]
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '`')
                .collect(),
        )
    };
    let from_help = named(&h.stdout)
        .unwrap_or_else(|| panic!("help stuck names a guide with cat: {}", h.stdout));
    let doc = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("share/docs/banto.md"),
    )
    .unwrap();
    assert_eq!(named(&doc).as_deref(), Some(from_help.as_str()), "banto.md");
    assert!(
        doc_files().contains(&from_help.as_str()),
        "{from_help} is shipped"
    );
    let guide = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("share/docs")
            .join(&from_help),
    )
    .unwrap();
    assert!(guide.contains("bnt-rollback --list"), "{guide}");
}

// ---------------------------------------------------------------- next (lead)

/// The lead's next: (name, set up the ledger, phase word, the next line contains)
#[test]
fn lead_next_by_state_table() {
    type Setup = fn(&Sandbox);
    let cases: Vec<(&str, Setup, &str, &str)> = vec![
        (
            "unread",
            |s| {
                s.insert_message("request", "banto", "lead", "do this");
            },
            "Phase: message (unread 1)",
            "bnt inbox",
        ),
        ("no tasks", |_| {}, "Phase: start", "bnt worker <task>"),
        (
            "worker not yet",
            |s| add_task(s, "a", 0, false),
            "Phase: workers",
            "bnt worker a",
        ),
        (
            "working",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
            },
            "Phase: workers",
            "bnt wait",
        ),
        (
            "report came",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a', report_sha='abc1234'");
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: DONE",
                    now() - 1000,
                );
            },
            "Phase: workers",
            "bnt verify a",
        ),
        (
            "a new report after a passed verify",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                verify_run(s, "a", Some(0), now() - 5000);
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: DONE",
                    now() - 1000,
                );
            },
            "Phase: workers",
            "bnt verify a",
        ),
        (
            "verify running",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: DONE",
                    now() - 2000,
                );
                verify_run(s, "a", None, now() - 1000);
            },
            "Phase: workers",
            "bnt wait --verify a",
        ),
        (
            "verify not run because of uncommitted changes",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: DONE",
                    now() - 2000,
                );
                s.db().execute(
                    "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', '{\"op\":\"verify-start\",\"task\":\"a\"}')",
                    rusqlite::params![now() - 1000, JOB],
                ).unwrap();
                let run = s
                    .db()
                    .query_row("SELECT max(seq) FROM events", [], |r| r.get::<_, i64>(0))
                    .unwrap();
                s.db().execute(
                    "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'bnt', 'note', ?3)",
                    rusqlite::params![now() - 900, JOB, format!(r#"{{"op":"verify-done","task":"a","run":{run},"rc":5,"dirty":1}}"#)],
                ).unwrap();
            },
            "Phase: workers",
            "bnt verify a",
        ),
        (
            "verified, REVIEW: no",
            |s| {
                add_task(s, "a", 0, false);
                reported_and_verified(s, "a", 0, now() - 1000);
            },
            "Phase: workers",
            "bnt merge a",
        ),
        (
            "verified, REVIEW: yes, no reviewer yet",
            |s| {
                add_task(s, "a", 0, true);
                reported_and_verified(s, "a", 0, now() - 1000);
            },
            "Phase: workers",
            "bnt reviewer a",
        ),
        (
            "reviewer OK",
            |s| {
                add_task(s, "a", 0, true);
                reported_and_verified(s, "a", 0, now() - 2000);
                read_message(
                    s,
                    "report",
                    "reviewer:a",
                    "lead",
                    "VERDICT: OK\nno problems",
                    now() - 1000,
                );
            },
            "Phase: workers",
            "bnt merge a",
        ),
        (
            "reviewer OK is for an old report (not checked after the new report)",
            |s| {
                add_task(s, "a", 0, true);
                read_message(
                    s,
                    "report",
                    "reviewer:a",
                    "lead",
                    "VERDICT: OK",
                    now() - 3000,
                );
                reported_and_verified(s, "a", 0, now() - 1000);
            },
            "Phase: workers",
            "bnt reviewer a",
        ),
        (
            "reviewer needs-fix",
            |s| {
                add_task(s, "a", 0, true);
                reported_and_verified(s, "a", 0, now() - 2000);
                read_message(
                    s,
                    "report",
                    "reviewer:a",
                    "lead",
                    "VERDICT: needs-fix (2)",
                    now() - 1000,
                );
            },
            "Phase: workers",
            "bnt post rework a",
        ),
        (
            "verify failed",
            |s| {
                add_task(s, "a", 0, false);
                reported_and_verified(s, "a", 1, now() - 1000);
            },
            "Phase: workers",
            "bnt post rework a",
        ),
        (
            "verify failed, two reworks done",
            |s| {
                add_task(s, "a", 0, false);
                reported_and_verified(s, "a", 1, now() - 1000);
                set_task(s, "a", "rework=2");
            },
            "Phase: workers",
            "bnt post question",
        ),
        (
            "no report yet after the rework",
            |s| {
                add_task(s, "a", 0, false);
                reported_and_verified(s, "a", 1, now() - 3000);
                read_message(s, "rework", "lead", "worker:a", "fix it", now() - 1000);
            },
            "Phase: workers",
            "bnt wait",
        ),
        (
            "the worker asks with BLOCKED",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "Report: x (sha 1)\n\nSTATUS: BLOCKED (needs auth)\nQUESTION: which one?",
                    now() - 1000,
                );
            },
            "Phase: workers",
            "bnt inbox → if you find out, cat answer.md | bnt post rework a (not counted) / if it hits always-ask, bnt post question",
        ),
        (
            "the worker asks with needs_context (lowercase, after verify too)",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: needs_context",
                    now() - 2000,
                );
                verify_run(s, "a", Some(0), now() - 1000);
            },
            "Phase: workers",
            "cat answer.md | bnt post rework a (not counted)",
        ),
        (
            "after the answer rework",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: BLOCKED",
                    now() - 2000,
                );
                read_message(s, "rework", "lead", "worker:a", "answer", now() - 1000);
            },
            "Phase: workers",
            "bnt wait",
        ),
        (
            "DONE after the answer",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: BLOCKED",
                    now() - 3000,
                );
                read_message(s, "rework", "lead", "worker:a", "answer", now() - 2000);
                read_message(
                    s,
                    "report",
                    "worker:a",
                    "lead",
                    "STATUS: DONE",
                    now() - 1000,
                );
            },
            "Phase: workers",
            "bnt verify a",
        ),
        (
            "no STATUS line in the report",
            |s| {
                add_task(s, "a", 0, false);
                set_task(s, "a", "worker='x-a'");
                read_message(s, "report", "worker:a", "lead", "finished", now() - 1000);
            },
            "Phase: workers",
            "cat rewrite.md | bnt post rework a",
        ),
        (
            "all merged",
            |s| {
                add_task(s, "a", 0, false);
                add_task(s, "b", 1, false);
                set_task(s, "a", "merged_at=1");
                set_task(s, "b", "merged_at=2");
            },
            "Phase: final-ready",
            "bnt verify --integration",
        ),
        (
            "awaiting final",
            |s| {
                s.db()
                    .execute(
                        "UPDATE jobs SET state='awaiting_final' WHERE name=?1",
                        [JOB],
                    )
                    .unwrap();
            },
            "Phase: awaiting-final",
            "bnt wait --message --timeout 1800 once with Bash run_in_background",
        ),
        (
            "waiting",
            |s| {
                s.db()
                    .execute("UPDATE jobs SET state='waiting' WHERE name=?1", [JOB])
                    .unwrap();
            },
            "Phase: waiting",
            "bnt wait --message --timeout 1800 once with Bash run_in_background",
        ),
        (
            "closing",
            |s| {
                s.db()
                    .execute("UPDATE jobs SET state='closing' WHERE name=?1", [JOB])
                    .unwrap();
                s.db().execute(
                "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', ?3)",
                rusqlite::params![now(), JOB, r#"{"op":"finish","route":"done","result":"success"}"#],
            ).unwrap();
            },
            "Phase: closing",
            "cat notice.md | bnt finish done --result success again (continues. The notice is the same body as the first time",
        ),
        (
            "closing, unread (came while closing)",
            |s| {
                s.db()
                    .execute("UPDATE jobs SET state='closing' WHERE name=?1", [JOB])
                    .unwrap();
                s.db().execute(
                "INSERT INTO events(at, job, actor, ev, data) VALUES (?1, ?2, 'lead', 'note', ?3)",
                rusqlite::params![now(), JOB, r#"{"op":"finish","route":"hold","result":"abort"}"#],
            ).unwrap();
                s.insert_message("stop", "banto", "lead", "stop it");
            },
            "Phase: message (unread 1)",
            "bnt inbox",
        ),
        (
            "reviewer launched, no report yet",
            |s| {
                add_task(s, "a", 0, true);
                reported_and_verified(s, "a", 0, now() - 2000);
                reviewer_started(s, "a", now() - 1000);
            },
            "Phase: workers",
            "bnt land --timeout 1800 once with Bash run_in_background",
        ),
        (
            "the reviewer was launched for an old report",
            |s| {
                add_task(s, "a", 0, true);
                reviewer_started(s, "a", now() - 5000);
                reported_and_verified(s, "a", 0, now() - 2000);
            },
            "Phase: workers",
            "bnt reviewer a",
        ),
        (
            "closed",
            |s| {
                s.db()
                    .execute("UPDATE jobs SET state='done' WHERE name=?1", [JOB])
                    .unwrap();
            },
            "Phase: closed",
            "nothing to do",
        ),
    ];
    for (name, setup, phase, next) in cases {
        let s = Sandbox::seeded();
        as_repo(&s);
        setup(&s);
        let o = out_next(&mut s.lead());
        // in a phase, the guide split from the core lead.md for that phase is named by its absolute path
        let docs: &[&str] = match phase
            .trim_start_matches("Phase: ")
            .split(' ')
            .next()
            .unwrap()
        {
            "start" => &[names::LEAD_START_DOC],
            "workers" => &[names::LEAD_WORKERS_DOC],
            "final-ready" => &[
                names::LEAD_MERGE_DOC,
                names::LEAD_DECISION_DOC,
                names::LEAD_FINISH_DOC,
            ],
            "awaiting-final" | "waiting" | "closing" => &[names::LEAD_FINISH_DOC],
            _ => &[],
        };
        let shown: Vec<&str> = o
            .stdout
            .lines()
            .filter(|l| l.starts_with("Guide: "))
            .collect();
        assert_eq!(shown.len(), docs.len(), "{name}:\n{}", o.stdout);
        for d in docs {
            let line = format!("Guide: {}/{d} (", s.dir.join(names::DOCS_DIR_REL).display());
            assert!(o.stdout.contains(&line), "{name}: no {line}:\n{}", o.stdout);
        }
        let next = next.replace("bnt", names::BIN);
        assert!(
            first_line(&o).starts_with(phase),
            "{name}: the first line is not {phase}:\n{}",
            o.stdout
        );
        assert!(
            last_line(&o).starts_with("Next: ") && last_line(&o).contains(&next),
            "{name}: no {next} in the next line:\n{}",
            o.stdout
        );
        // the defaults (parallel count, models) and the always-ask reference only with --full
        assert!(!o.stdout.contains("lead limit"), "{name}:\n{}", o.stdout);
        // the lead limit 4 is the BANTO_MAX_LEADS that Sandbox sets (the default comes from the machine and varies)
        let o = run(s.lead().args(["next", "--full"]), None);
        o.ok();
        assert!(
            o.stdout.contains(
                "parallel in one wave 2, lead limit 4, models worker sonnet, reviewer opus"
            ),
            "{name}:\n{}",
            o.stdout
        );
        assert!(
            o.stdout.contains(&format!(
                "Always-ask: follow the list in {} help ask-rules",
                names::BIN
            )),
            "{name}:\n{}",
            o.stdout
        );
    }
}

/// The words of `bnt land` in the Next line of the lead
fn next_runs_land(o: &Out) -> bool {
    let land = format!("{} {} --timeout", names::BIN, names::LAND_CMD);
    last_line(o).starts_with(names::NEXT_MARK) && last_line(o).contains(&land)
}

/// The lead's next holds the MCP steps only in an MCP-ok job and the Artifact steps only in an Artifact-ok job (the
/// lead's guide does not hold them)
#[test]
fn lead_next_shows_mcp_and_artifact_steps_only_in_such_a_job() {
    let mcp_step = "BLOCKED";
    let artifact_step = "Claude Docs";
    let s = Sandbox::seeded();
    let o = out_next(&mut s.lead());
    assert!(!o.stdout.contains(mcp_step), "{}", o.stdout);
    assert!(!o.stdout.contains(artifact_step), "{}", o.stdout);
    s.allow_artifact(JOB);
    let o = out_next(&mut s.lead());
    assert!(o.stdout.contains(artifact_step), "{}", o.stdout);
    assert!(!o.stdout.contains(mcp_step), "{}", o.stdout);
    s.allow_mcp(JOB);
    let o = out_next(&mut s.lead());
    assert!(o.stdout.contains(mcp_step), "{}", o.stdout);
}

/// A report that came (unread, and after it was read) points the lead to `bnt land`; a failed verify keeps the one
/// command of the rework, which is the lead's own step
#[test]
fn lead_next_runs_land_for_a_report_and_not_for_a_rework() {
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 0, false);
    set_task(&s, "a", "worker='x-a', report_sha='abc1234'");
    s.insert_message("report", "worker:a", "lead", "STATUS: DONE");
    let o = out_next(&mut s.lead());
    assert!(next_runs_land(&o), "{}", o.stdout);
    let o = run(s.lead().arg("inbox"), None);
    o.ok();
    let o = out_next(&mut s.lead());
    assert!(next_runs_land(&o), "{}", o.stdout);

    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 0, false);
    reported_and_verified(&s, "a", 1, now() - 1000);
    let o = out_next(&mut s.lead());
    assert!(!next_runs_land(&o), "{}", o.stdout);
    assert!(last_line(&o).contains("post rework a"), "{}", o.stdout);
}

#[test]
fn lead_next_prefers_merge_and_keeps_wave_and_parallel_limits() {
    let s = Sandbox::seeded();
    as_repo(&s);
    // wave 0 has 4 (one verified, one working, two not started), wave 1 has 1
    add_task(&s, "a", 0, false);
    add_task(&s, "b", 0, false);
    add_task(&s, "c", 0, false);
    add_task(&s, "d", 0, false);
    add_task(&s, "e", 1, false);
    reported_and_verified(&s, "a", 0, now() - 1000);
    set_task(&s, "b", "worker='x-b'");
    let o = out_next(&mut s.lead());
    // merge first
    assert!(last_line(&o).contains("merge a"), "{}", o.stdout);
    // parallel 2: a and b are running, so c and d wait for a slot
    assert!(
        o.stdout
            .contains("- c: waiting for a free slot (parallel limit of the wave)"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains("- e: later wave (now wave 0)"),
        "{}",
        o.stdout
    );

    // parallel 3 (the config environment variable): c can launch
    let o = run(
        s.lead()
            .env(names::env_var("WAVE_PARALLEL"), "3")
            .args(["next", "--full"]),
        None,
    );
    o.ok();
    assert!(o.stdout.contains("- c: no worker yet → "), "{}", o.stdout);
    assert!(
        o.stdout
            .contains("- d: waiting for a free slot (parallel limit of the wave)"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("parallel in one wave 3"), "{}", o.stdout);
    // the models of the personal config show too
    s.write_config("schema = 1\n[models]\nworker = \"haiku\"\n");
    let o = run(s.lead().args(["next", "--full"]), None);
    o.ok();
    assert!(o.stdout.contains("models worker haiku"), "{}", o.stdout);
}

/// There is no merge guidance (the `bnt merge` text, merge as a word). Not the substring "merge" in the whole output
/// (the output has the workspace path, and a job name with merge in it would fail by mistake)
fn assert_no_merge_hint(stdout: &str) {
    assert!(
        !stdout.contains(&format!("{} merge", names::BIN)),
        "{stdout}"
    );
    assert!(!stdout.split_whitespace().any(|w| w == "merge"), "{stdout}");
}

#[test]
fn scratch_next_does_not_say_merge_and_moves_to_next_wave_then_final() {
    // seed-job defaults to kind scratch (no integration branch; bnt merge refuses)
    let s = Sandbox::seeded();
    add_task(&s, "a", 0, false);
    add_task(&s, "b", 1, true);
    reported_and_verified(&s, "a", 0, now() - 5000);
    let o = out_next(&mut s.lead());
    assert_no_merge_hint(&o.stdout);
    assert!(
        o.stdout
            .contains("- a: verified (kind scratch; no integration)"),
        "{}",
        o.stdout
    );
    // wave 0 is verified, so it goes on to wave 1
    assert_eq!(
        last_line(&o),
        format!("Next: {} worker b", names::BIN),
        "{}",
        o.stdout
    );
    // when b of wave 1 also has REVIEW: yes and reviewer OK, all are verified -> check reports/ and final
    reported_and_verified(&s, "b", 0, now() - 3000);
    read_message(
        &s,
        "report",
        "reviewer:b",
        "lead",
        "VERDICT: OK",
        now() - 1000,
    );
    let o = out_next(&mut s.lead());
    assert_no_merge_hint(&o.stdout);
    assert!(!o.stdout.contains("--integration"), "{}", o.stdout);
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("tasks verified"), "{}", o.stdout);
    assert!(
        last_line(&o).contains("reports/") && last_line(&o).contains("post final"),
        "{}",
        o.stdout
    );
    // the rework after a failed verify is the same in scratch
    let s = Sandbox::seeded();
    add_task(&s, "a", 0, false);
    reported_and_verified(&s, "a", 1, now() - 1000);
    let o = out_next(&mut s.lead());
    assert!(last_line(&o).contains("post rework a"), "{}", o.stdout);
}

// ---------------------------------------------------------------- next (banto)

#[test]
fn banto_next_by_state_table() {
    type Setup = fn(&Sandbox);
    let cases: Vec<(&str, Setup, &str)> = vec![
        ("nothing", |_| {}, "nothing to do"),
        (
            "unanswered question",
            |s| {
                s.insert_message("question", "lead", "banto", &decisions_body(1, false));
            },
            "post answer",
        ),
        (
            "unread info",
            |s| {
                s.insert_message("info", "lead", "banto", "notice");
            },
            "inbox",
        ),
        (
            "undelivered for 31 minutes",
            |s| {
                s.insert_message_at("request", "banto", "lead", "do it", now() - 31 * 60_000);
            },
            "reopen 20261116-demo-x",
        ),
        (
            "something queued",
            |s| {
                s.db().execute(
                "INSERT INTO queue(at, args, body, reason) VALUES (?1, ?2, 'job', 'waiting for a slot')",
                rusqlite::params![now(), r#"["--project","p","--kind","scratch","qq","qtheme"]"#],
            ).unwrap();
            },
            "queue next",
        ),
    ];
    for (name, setup, next) in cases {
        let s = Sandbox::seeded();
        setup(&s);
        let o = out_next(&mut s.banto());
        assert!(
            first_line(&o).starts_with("Phase: banto ("),
            "{name}:\n{}",
            o.stdout
        );
        assert!(
            last_line(&o).starts_with("Next: ") && last_line(&o).contains(next),
            "{name}: no {next} in the next line:\n{}",
            o.stdout
        );
    }
    // unanswered comes before unread
    let s = Sandbox::seeded();
    s.insert_message("info", "lead", "banto", "notice");
    let q = s.insert_message("final", "lead", "banto", &decisions_body(1, false));
    let o = out_next(&mut s.banto());
    assert!(
        o.stdout.contains(&format!("Unanswered: {q} final")),
        "{}",
        o.stdout
    );
    assert!(last_line(&o).contains("post answer"), "{}", o.stdout);
    // undelivered for less than 30 minutes: only the line (reopen is not suggested)
    let s = Sandbox::seeded();
    s.insert_message_at("request", "banto", "lead", "do it", now() - 5 * 60_000);
    let o = out_next(&mut s.banto());
    assert!(o.stdout.contains("Undelivered 5 min"), "{}", o.stdout);
    assert!(!last_line(&o).contains("reopen"), "{}", o.stdout);
}

// ---------------------------------------------------------------- next (worker, reviewer, no role)

const WORKER_BIND: &str = "bind-worker-a";
const WORKER_SID: &str = "session-worker-a";

fn worker_sandbox() -> Sandbox {
    let s = Sandbox::seeded();
    add_task(&s, "a", 0, true);
    s.bind(JOB, "worker", Some("a"), WORKER_BIND, Some(WORKER_SID));
    s
}

#[test]
fn worker_next_shows_the_two_rules_and_report_states() {
    // scratch (no worktree): write to reports/
    let s = worker_sandbox();
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(first_line(&o).starts_with("Phase: work"), "{}", o.stdout);
    assert!(
        o.stdout
            .contains("Make sure a new test fails before the change"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("NEEDS_CONTEXT"), "{}", o.stdout);
    assert!(
        o.stdout
            .contains("No worktree (kind scratch): commit to no branch"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains("VERIFY: bnt slot -- mise run ci"),
        "{}",
        o.stdout
    );
    assert!(
        last_line(&o).contains(&format!("{} report", names::BIN)),
        "{}",
        o.stdout
    );

    // repo with a worktree: shows the branch to commit to, not the reports/ judgment
    s.db()
        .execute(
            "UPDATE jobs SET kind='repo', branch='bnt/demo' WHERE name=?1",
            [JOB],
        )
        .unwrap();
    set_task(&s, "a", "wt='/tmp/wt-a', branch='banto/demo--a'");
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(
        o.stdout
            .contains("worktree: /tmp/wt-a (commit to branch banto/demo--a)"),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("No worktree"), "{}", o.stdout);
    assert!(
        o.stdout
            .contains("Make sure a new test fails before the change"),
        "{}",
        o.stdout
    );

    // reported
    read_message(
        &s,
        "report",
        "worker:a",
        "lead",
        "STATUS: DONE",
        now() - 2000,
    );
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(
        first_line(&o).starts_with("Phase: reported"),
        "{}",
        o.stdout
    );
    // a rework came (unread) -> inbox; after reading -> rework
    let rw = s.insert_message_at("rework", "lead", "worker:a", "fix it", now() - 1000);
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(first_line(&o).starts_with("Phase: message"), "{}", o.stdout);
    assert!(last_line(&o).contains("inbox"), "{}", o.stdout);
    s.db()
        .execute(
            "UPDATE messages SET read_at=?2 WHERE id=?1",
            rusqlite::params![rw, now()],
        )
        .unwrap();
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(first_line(&o).starts_with("Phase: rework"), "{}", o.stdout);
    // stops when the job closes
    s.db()
        .execute("UPDATE jobs SET state='held' WHERE name=?1", [JOB])
        .unwrap();
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(first_line(&o).starts_with("Phase: closed"), "{}", o.stdout);
    assert!(
        last_line(&o).contains("do nothing and stop"),
        "{}",
        o.stdout
    );
}

#[test]
fn worker_next_shows_the_new_test_rule_only_when_acceptance_asks_for_a_test() {
    let s = worker_sandbox();
    let rule = "Make sure a new test fails before the change";
    let brief = |acceptance: &str| {
        format!(
            "GOAL: g\nSCOPE: a.txt\nACCEPTANCE:\n- {acceptance}\nVERIFY: true\nSETUP: none\nREVIEW: no\n"
        )
    };
    s.write_brief("a", &brief("the survey lists the options"));
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(!o.stdout.contains(rule), "{}", o.stdout);
    assert!(o.stdout.contains("NEEDS_CONTEXT"), "{}", o.stdout);
    s.write_brief("a", &brief("one Test covers the empty case"));
    let o = out_next(&mut s.worker("a", WORKER_BIND, WORKER_SID));
    assert!(o.stdout.contains(rule), "{}", o.stdout);
}

#[test]
fn reviewer_next_review_then_reported() {
    let s = worker_sandbox();
    s.bind(
        JOB,
        "reviewer",
        Some("a"),
        "bind-reviewer-a",
        Some("session-reviewer-a"),
    );
    let reviewer = || {
        let mut c = s.cmd();
        c.env(names::env_var("ROLE"), "reviewer")
            .env(names::env_var("JOB"), JOB)
            .env(names::env_var("TASK"), "a")
            .env(names::env_var("BIND"), "bind-reviewer-a")
            .env("CLAUDE_CODE_SESSION_ID", "session-reviewer-a");
        c
    };
    read_message(
        &s,
        "report",
        "worker:a",
        "lead",
        "STATUS: DONE",
        now() - 3000,
    );
    let o = out_next(&mut reviewer());
    assert!(first_line(&o).starts_with("Phase: review"), "{}", o.stdout);
    assert!(o.stdout.contains("a.reviewer.md"), "{}", o.stdout);
    assert!(o.stdout.contains("VERDICT: OK"), "{}", o.stdout);
    read_message(
        &s,
        "report",
        "reviewer:a",
        "lead",
        "VERDICT: OK",
        now() - 1000,
    );
    let o = out_next(&mut reviewer());
    assert!(
        first_line(&o).starts_with("Phase: reported"),
        "{}",
        o.stdout
    );
}

#[test]
fn next_without_role_is_exit_3() {
    let s = Sandbox::seeded();
    let o = run(s.cmd().arg("next"), None);
    o.fails(3);
    assert!(first_line(&o).starts_with("Phase: no role"), "{}", o.stdout);
    run(s.cmd().args(["next", "x"]), None).fails(2);
}

// ---------------------------------------------------------------- queue and start --from-queue

/// The banto with fake hc and claude
fn fore(s: &Sandbox) -> Command {
    let mut c = s.banto();
    s.with_claude(&mut c);
    c
}

fn queue_sandbox() -> Sandbox {
    let s = Sandbox::seeded();
    s.hc();
    s.fake_claude();
    s
}

fn queue_add(s: &Sandbox, extra: &[&str], body: &str) -> Out {
    run(fore(s).args(["queue", "add"]).args(extra), Some(body))
}

fn queued(s: &Sandbox) -> Vec<(i64, Option<String>)> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT id, started FROM queue ORDER BY id")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn queue_add_checks_args_like_start_and_only_banto() {
    let s = queue_sandbox();
    // the same checks as start (kind repo without a repo). Nothing is queued
    queue_add(&s, &["--project", "p", "qq", "qtheme"], "job").fails(2);
    queue_add(
        &s,
        &["--project", "p", "--kind", "scratch", "Bad!", "t"],
        "job",
    )
    .fails(2);
    queue_add(&s, &["--reason"], "job").fails(2);
    queue_add(
        &s,
        &["--project", "p", "--kind", "scratch", "qq", "qtheme"],
        "",
    )
    .fails(2);
    assert!(queued(&s).is_empty());
    // a lead cannot queue
    run(
        s.lead().args([
            "queue",
            "add",
            "--project",
            "p",
            "--kind",
            "scratch",
            "qq",
            "qtheme",
        ]),
        Some("job"),
    )
    .fails(3);
    // queue (with a reason)
    let o = queue_add(
        &s,
        &[
            "--reason",
            "waiting for a running slot",
            "--project",
            "p",
            "--kind",
            "scratch",
            "qq",
            "qtheme",
        ],
        "first line of the job\nin detail",
    );
    o.ok();
    assert!(o.stdout.starts_with("Queued: queue 1"), "{}", o.stdout);
    let (args, body, reason): (String, String, String) = s
        .db()
        .query_row("SELECT args, body, reason FROM queue WHERE id=1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(
        args,
        r#"["--project","p","--kind","scratch","qq","qtheme"]"#
    );
    assert_eq!(body, "first line of the job\nin detail");
    assert_eq!(reason, "waiting for a running slot");
    let l = run(s.banto().args(["queue", "list"]), None);
    l.ok();
    assert!(
        l.stdout
            .contains("reason=waiting for a running slot — first line of the job"),
        "{}",
        l.stdout
    );
    assert!(l.stdout.contains("Queue: 1"), "{}", l.stdout);
}

#[test]
fn queue_next_gate_and_declare_and_start_from_queue_records_started() {
    let s = queue_sandbox();
    // write the declaration src to the running job (JOB, scratch)
    s.db()
        .execute(
            "INSERT INTO declares(job, repo, paths, shared) VALUES (?1, NULL, '[\"src\"]', '[]')",
            [JOB],
        )
        .unwrap();
    // empty -> 0
    let o = run(fore(&s).args(["queue", "next"]), None);
    o.ok();
    assert!(o.stdout.starts_with("The queue is empty"), "{}", o.stdout);
    // 1: the declaration overlaps, 2: it does not
    queue_add(
        &s,
        &[
            "--project",
            "p",
            "--kind",
            "scratch",
            "--paths",
            "src/a",
            "q1",
            "qone",
        ],
        "first",
    )
    .ok();
    queue_add(
        &s,
        &["--project", "p", "--kind", "scratch", "q2", "qtwo"],
        "second",
    )
    .ok();
    let o = run(fore(&s).args(["queue", "next"]), None);
    o.ok();
    // queue 1 overlaps the declaration of the running job, so next offers 2 and names the job it overlaps
    assert!(o.stdout.contains(JOB), "{}", o.stdout);
    assert!(
        last_line(&o).contains("start --from-queue 2"),
        "{}",
        o.stdout
    );
    // the running limit (JOB is running) -> exit 12
    let o = run(
        fore(&s)
            .env(names::env_var("MAX_LEADS"), "1")
            .args(["queue", "next"]),
        None,
    );
    o.fails(12);
    // next does not start
    assert_eq!(queued(&s), vec![(1, None), (2, None)]);

    // --from-queue cannot be used with other arguments
    run(
        fore(&s).args(["start", "--from-queue", "2", "--project", "p"]),
        None,
    )
    .fails(2);
    run(
        fore(&s).args(["start", "--project", "p", "--from-queue", "2"]),
        None,
    )
    .fails(2);
    run(fore(&s).args(["start", "--from-queue", "9"]), None).fails(2);
    // start: with the queued args and job text; started gets the job name
    let o = run(fore(&s).args(["start", "--from-queue", "2"]), None);
    o.ok();
    assert!(o.stdout.contains("started from queue 2"), "{}", o.stdout);
    let date: String = banto_cli::timefmt::compact_at(now(), TEST_TZ_OFFSET_MS)
        .chars()
        .take(8)
        .collect();
    let name = format!("{date}-qtwo");
    assert_eq!(queued(&s), vec![(1, None), (2, Some(name.clone()))]);
    let (short, kind): (String, String) = s
        .db()
        .query_row("SELECT short, kind FROM jobs WHERE name=?1", [&name], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((short.as_str(), kind.as_str()), ("q2", "scratch"));
    let body: String = s
        .db()
        .query_row(
            "SELECT body FROM messages WHERE job=?1 AND kind='request' ORDER BY id LIMIT 1",
            [&name],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(body, "second");
    // the second time: exit 7 (starts nothing)
    let calls = s.hc_calls().len();
    run(fore(&s).args(["start", "--from-queue", "2"]), None).fails(7);
    assert!(
        !s.hc_calls()[calls..].iter().any(|c| c.starts_with("run")),
        "{:?}",
        s.hc_calls()
    );
    // list does not show started ones by default (--all does)
    let l = run(s.banto().args(["queue", "list"]), None);
    assert!(!l.stdout.contains("qtwo"), "{}", l.stdout);
    let l = run(s.banto().args(["queue", "list", "--all"]), None);
    assert!(
        l.stdout.contains(&format!("started={name}")),
        "{}",
        l.stdout
    );
}

#[test]
fn start_from_queue_failing_start_leaves_queue_unstarted() {
    let s = queue_sandbox();
    // the lead name is the same as a running job (the seeded short) -> start refuses; the queue item stays not started
    let short: String = s
        .db()
        .query_row("SELECT short FROM jobs WHERE name=?1", [JOB], |r| r.get(0))
        .unwrap();
    queue_add(
        &s,
        &["--project", "p", "--kind", "scratch", &short, "qdup"],
        "job",
    )
    .ok();
    let o = run(fore(&s).args(["start", "--from-queue", "1"]), None);
    assert_ne!(o.code, 0, "{}", o.stdout);
    assert_eq!(queued(&s), vec![(1, None)]);
}

/// One item of `queue list --all --json` by its ID
fn queue_item(s: &Sandbox, id: i64) -> serde_json::Value {
    let o = run(s.banto().args(["queue", "list", "--all", "--json"]), None);
    o.ok();
    let v: serde_json::Value = serde_json::from_str(&o.stdout).unwrap();
    v["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no queue item {id}: {v}"))
}

#[test]
fn queue_cancel_hides_from_list_and_next_and_refuses_start() {
    let s = queue_sandbox();
    for (short, body) in [("q1", "first"), ("q2", "second"), ("q3", "third")] {
        queue_add(
            &s,
            &["--project", "p", "--kind", "scratch", short, "qtheme"],
            body,
        )
        .ok();
    }
    // no reason, no ID, not a number, from a lead: refused
    let o = run(fore(&s).args(["queue", "cancel", "1"]), None);
    o.fails(2);
    assert!(o.stderr.contains("--reason"), "{}", o.stderr);
    run(
        fore(&s).args(["queue", "cancel", "1", "--reason", " "]),
        None,
    )
    .fails(2);
    run(fore(&s).args(["queue", "cancel", "--reason", "done"]), None).fails(2);
    run(
        fore(&s).args(["queue", "cancel", "x", "--reason", "done"]),
        None,
    )
    .fails(2);
    run(
        fore(&s).args(["queue", "cancel", "9", "--reason", "done"]),
        None,
    )
    .fails(2);
    run(
        s.lead().args(["queue", "cancel", "1", "--reason", "done"]),
        None,
    )
    .fails(3);

    // cancel
    let o = run(
        fore(&s).args(["queue", "cancel", "1", "--reason", "done by PR #3"]),
        None,
    );
    o.ok();
    assert!(o.stdout.starts_with("Cancelled: queue 1"), "{}", o.stdout);
    // left in events
    let ev = events(&s, &[]);
    assert!(
        ev.iter().any(|v| v["ev"] == "queue"
            && v["data"]["op"] == "cancel"
            && v["data"]["id"] == 1
            && v["data"]["reason"] == "done by PR #3"),
        "{ev:?}"
    );
    // not in list; in --all with the reason
    let l = run(s.banto().args(["queue", "list"]), None);
    l.ok();
    assert!(!l.stdout.contains("first"), "{}", l.stdout);
    assert!(l.stdout.contains("Queue: 2"), "{}", l.stdout);
    let l = run(s.banto().args(["queue", "list", "--all"]), None);
    l.ok();
    assert!(l.stdout.contains("cancelled=done by PR #3"), "{}", l.stdout);
    assert!(l.stdout.contains("Queue: 3"), "{}", l.stdout);
    // next does not pick a cancelled one
    let o = run(fore(&s).args(["queue", "next"]), None);
    o.ok();
    assert!(
        last_line(&o).contains("start --from-queue 2"),
        "{}",
        o.stdout
    );
    // start --from-queue refuses; the queue item stays not started and no job is made
    let jobs = || -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM jobs", [], |r| r.get(0))
            .unwrap()
    };
    let jobs0 = jobs();
    let o = run(fore(&s).args(["start", "--from-queue", "1"]), None);
    o.fails(7);
    assert!(o.stderr.contains(names::FIX_MARK), "{}", o.stderr);
    assert_eq!(jobs(), jobs0);
    assert!(queue_item(&s, 1)["started"].is_null());
    // a second cancel is refused too and keeps the first reason
    let o = run(
        fore(&s).args(["queue", "cancel", "1", "--reason", "once more"]),
        None,
    );
    o.fails(7);
    assert_eq!(queue_item(&s, 1)["cancelled"], "done by PR #3");

    // a started one cannot be cancelled
    run(fore(&s).args(["start", "--from-queue", "2"]), None).ok();
    let o = run(
        fore(&s).args(["queue", "cancel", "2", "--reason", "drop it"]),
        None,
    );
    o.fails(7);
    assert!(o.stderr.contains(names::FIX_MARK), "{}", o.stderr);
    let q2 = queue_item(&s, 2);
    assert!(
        q2["cancelled"].is_null() && q2["started"].is_string(),
        "{q2}"
    );
    // cancelling works in the --reason=… form too
    run(
        fore(&s).args(["queue", "cancel", "--reason=not-needed", "3"]),
        None,
    )
    .ok();
    let l = run(s.banto().args(["queue", "list"]), None);
    assert!(l.stdout.contains("Queue: 0"), "{}", l.stdout);
    assert_eq!(queued(&s).len(), 3);
}

// ---------------------------------------------------------------- events

fn events(s: &Sandbox, extra: &[&str]) -> Vec<serde_json::Value> {
    let o = run(s.cmd().args(["events", "--json"]).args(extra), None);
    o.ok();
    o.stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}

#[test]
fn events_are_json_lines_in_seq_order_and_since_filters() {
    let s = Sandbox::seeded();
    run(s.lead().args(["post", "info"]), Some("notice")).ok();
    let all = events(&s, &[]);
    assert!(all.len() >= 2, "{all:?}");
    let seqs: Vec<i64> = all.iter().map(|v| v["seq"].as_i64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
    for v in &all {
        for k in ["seq", "at", "job", "actor", "ev", "data"] {
            assert!(v.get(k).is_some(), "{k}: {v}");
        }
        assert!(v["data"].is_object(), "{v}");
    }
    let first = seqs[0].to_string();
    let after = events(&s, &["--since", &first]);
    assert_eq!(after.len(), all.len() - 1);
    assert_eq!(after[0]["seq"].as_i64().unwrap(), seqs[1]);
    let last = seqs.last().unwrap().to_string();
    assert!(events(&s, &["--since", &last]).is_empty());
    // no --json; seq is not a number
    run(s.cmd().arg("events"), None).fails(2);
    run(s.cmd().args(["events", "--json", "--since", "x"]), None).fails(2);
}

// ---------------------------------------------------------------- the real flow (worker -> report -> verify -> merge)

mod flow {
    //! Runs the commands that next prints, as they are. worker, report, verify and merge are real; hc and claude are fakes
    use super::*;
    use std::path::{Path, PathBuf};

    const INT: &str = "banto/demo-x";

    fn herd(s: &Sandbox) -> Command {
        let mut c = s.lead();
        s.wire(&mut c);
        c
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        // the test rule: env_clear, then only HOME and PATH (common::git_cmd: no system config, no guessed name or email).
        // The test's own commits pass the name with -c (so the test's git works in a repository without an ident too)
        let mut a = vec!["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        a.extend_from_slice(args);
        git_in(dir, TEST_PATH, dir, &a)
    }

    fn job_dir(s: &Sandbox) -> PathBuf {
        s.root().join(names::JOBS_DIR).join(JOB)
    }

    /// A kind repo job, a bound lead, a registered banto, fake hc, fake claude and a git repository with a check of its
    /// own (verify_full of the config), so that `REVIEW: no` of a brief counts
    fn lab() -> Sandbox {
        let s = Sandbox::new();
        s.hc();
        s.fake_claude();
        run(s.banto().args(["banto", "register"]), None).ok();
        run(
            s.dev().args(["dev", "seed-job", JOB, "--kind", "repo"]),
            None,
        )
        .ok();
        s.bind(JOB, "lead", None, BIND, Some(SID));
        s.set_status(LEAD_TERM, "idle");
        let repo = s.dir.join("repo");
        // set the local name and email too (the bnt merge commit needs them; CI's ubuntu cannot guess and refuses an empty ident)
        init_repo(&repo, TEST_PATH, &repo, "main");
        std::fs::write(repo.join("README.md"), "x\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        s.db()
            .execute(
                "UPDATE jobs SET repo=?1, branch=?2, base='main' WHERE name=?3",
                rusqlite::params![repo.display().to_string(), INT, JOB],
            )
            .unwrap();
        s.set_verify_full("true");
        s
    }

    /// The worker (binds the bind that worker wrote to the ledger through the SessionStart hook)
    fn bound_worker(s: &Sandbox, task: &str, sid: &str) -> Command {
        let bind: String = s
            .db()
            .query_row(
                "SELECT bind FROM terms WHERE name=?1",
                [format!("{LEAD_TERM}-{task}")],
                |r| r.get(0),
            )
            .unwrap();
        let mut h = s.cmd();
        h.env(names::env_var("ROLE"), "worker")
            .env(names::env_var("JOB"), JOB)
            .env(names::env_var("TASK"), task)
            .env(names::env_var("BIND"), &bind)
            .args(["hook", "session-start"]);
        let o = run(
            &mut h,
            Some(&format!(r#"{{"session_id":"{sid}","source":"startup"}}"#)),
        );
        assert_eq!(o.code, 0, "{}", o.stderr);
        let mut c = s.cmd();
        c.env(names::env_var("ROLE"), "worker")
            .env(names::env_var("JOB"), JOB)
            .env(names::env_var("TASK"), task)
            .env(names::env_var("BIND"), &bind)
            .env("CLAUDE_CODE_SESSION_ID", sid);
        s.wire(&mut c);
        c
    }

    /// The command of the next line (from the head of `Next: <cmd>…`, takes `bnt <subcommand> <args>`)
    fn next_cmd(o: &Out) -> Vec<String> {
        let line = last_line(o)
            .strip_prefix("Next: ")
            .unwrap_or("")
            .to_string();
        let words: Vec<String> = line
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ','))
            .map(str::to_string)
            .collect();
        let at = words
            .iter()
            .position(|w| w == names::BIN)
            .unwrap_or_else(|| panic!("no {} in the next line: {line}", names::BIN));
        words[at + 1..]
            .iter()
            // up to the words of the English sentence (once, and, …)
            .take_while(|w| {
                !w.is_empty()
                    && w.is_ascii()
                    && !["once", "and", "then", "with"].contains(&w.as_str())
            })
            .cloned()
            .collect()
    }

    fn lead_next(s: &Sandbox) -> Out {
        out_next(&mut herd(s))
    }

    #[test]
    fn next_drives_worker_report_verify_merge() {
        let s = lab();
        let o = lead_next(&s);
        assert!(first_line(&o).starts_with("Phase: start"), "{}", o.stdout);
        // write the brief and run the worker that next shows
        let brief = "GOAL: add a\nSCOPE: a.txt\nACCEPTANCE:\n- a.txt exists\nVERIFY: test -f a.txt\nSETUP: none\nREVIEW: no\n";
        std::fs::create_dir_all(job_dir(&s).join("briefs")).unwrap();
        std::fs::write(job_dir(&s).join("briefs/t1.md"), brief).unwrap();
        assert_eq!(next_cmd(&o)[0], "worker");
        run(herd(&s).args(["worker", "t1"]), None).ok();

        // the worker is working
        let o = lead_next(&s);
        assert!(
            o.stdout.contains("- t1: the worker is working"),
            "{}",
            o.stdout
        );
        assert_eq!(next_cmd(&o), [names::LAND_CMD, "--timeout", "1800"]);

        // the worker's next: worktree and branch, two judgments, report
        let mut d = bound_worker(&s, "t1", "session-worker-t1");
        let o = out_next(&mut d);
        let w = job_dir(&s).join("wt").join("t1");
        assert!(first_line(&o).starts_with("Phase: work"), "{}", o.stdout);
        assert!(
            o.stdout.contains(&format!(
                "worktree: {} (commit to branch demo-x--t1)",
                w.display()
            )),
            "{}",
            o.stdout
        );
        assert_eq!(next_cmd(&o), ["report"]);
        std::fs::write(w.join("a.txt"), "a").unwrap();
        git(&w, &["add", "a.txt"]);
        git(&w, &["commit", "-q", "-m", "a"]);
        std::fs::write(job_dir(&s).join("reports/t1.md"), "STATUS: DONE\n").unwrap();
        run(
            bound_worker(&s, "t1", "session-worker-t1").arg("report"),
            None,
        )
        .ok();
        let o = out_next(&mut bound_worker(&s, "t1", "session-worker-t1"));
        assert!(
            first_line(&o).starts_with("Phase: reported"),
            "{}",
            o.stdout
        );

        // the lead: the report is unread -> inbox -> verify -> merge (each Next is bnt land, which runs these steps;
        // here they run one by one)
        let land = [names::LAND_CMD, "--timeout", "1800"];
        let o = lead_next(&s);
        assert!(first_line(&o).starts_with("Phase: message"), "{}", o.stdout);
        assert_eq!(next_cmd(&o), land);
        run(herd(&s).arg("inbox"), None).ok();
        let o = lead_next(&s);
        assert_eq!(next_cmd(&o), land, "{}", o.stdout);
        run(herd(&s).args(["verify", "t1"]), None).ok();
        let o = lead_next(&s);
        assert_eq!(next_cmd(&o), land, "{}", o.stdout);
        assert!(o.stdout.contains("merge t1"), "{}", o.stdout);
        run(herd(&s).args(["merge", "t1"]), None).ok();

        // all merged -> the integration verify and final
        let o = lead_next(&s);
        assert!(
            first_line(&o).starts_with("Phase: final-ready"),
            "{}",
            o.stdout
        );
        assert_eq!(next_cmd(&o), land, "{}", o.stdout);
        run(herd(&s).args(["verify", "--integration"]), None).ok();
    }

    #[test]
    fn next_after_failed_real_verify_is_rework_then_wait() {
        let s = lab();
        let brief = "GOAL: a\nSCOPE: a.txt\nACCEPTANCE:\n- a\nVERIFY: test -f a.txt\nSETUP: none\nREVIEW: no\n";
        std::fs::create_dir_all(job_dir(&s).join("briefs")).unwrap();
        std::fs::write(job_dir(&s).join("briefs/t1.md"), brief).unwrap();
        run(herd(&s).args(["worker", "t1"]), None).ok();
        std::fs::write(job_dir(&s).join("reports/t1.md"), "STATUS: DONE\n").unwrap();
        run(
            bound_worker(&s, "t1", "session-worker-t1").arg("report"),
            None,
        )
        .ok();
        run(herd(&s).arg("inbox"), None).ok();
        // a.txt is not committed, so verify fails (exit 5)
        run(herd(&s).args(["verify", "t1"]), None).fails(5);
        let o = lead_next(&s);
        assert_eq!(
            next_cmd(&o)[..],
            ["post", "rework", "t1"][..],
            "{}",
            o.stdout
        );
        run(
            herd(&s).args(["post", "rework", "t1"]),
            Some("a.txt is missing"),
        )
        .ok();
        // until the worker reads it, it waits as "not read"
        let o = lead_next(&s);
        assert!(
            o.stdout
                .contains(&format!("- t1: {}", banto_cli::guide::UNREAD_WHY)),
            "{}",
            o.stdout
        );
        assert_eq!(next_cmd(&o), [names::LAND_CMD, "--timeout", "1800"]);
        run(
            bound_worker(&s, "t1", "session-worker-t1").arg("inbox"),
            None,
        )
        .ok();
        let o = lead_next(&s);
        assert!(o.stdout.contains("- t1: fixing the rework"), "{}", o.stdout);
        assert_eq!(next_cmd(&o), [names::LAND_CMD, "--timeout", "1800"]);
    }
}

// ---------------------------------------------------------------- project records

fn set_project(s: &Sandbox, project: &str) {
    s.db()
        .execute("UPDATE jobs SET project=?2 WHERE name=?1", [JOB, project])
        .unwrap();
}

fn project_dir(s: &Sandbox, project: &str) -> std::path::PathBuf {
    s.root().join(names::PROJECTS_DIR).join(project)
}

#[test]
fn lead_next_shows_project_records_at_start_and_end() {
    let s = Sandbox::seeded();
    set_project(&s, "claude-home");
    let dir = project_dir(&s, "claude-home");
    let pit = dir.join(names::PROJECT_PITFALLS);
    let mem = dir.join(names::PROJECT_MEMORY);
    // start (no tasks): two paths and whether they exist. bnt makes none
    let o = out_next(&mut s.lead());
    assert!(first_line(&o).starts_with("Phase: start"), "{}", o.stdout);
    let line = o
        .stdout
        .lines()
        .find(|l| l.contains(names::PROJECT_PITFALLS))
        .unwrap_or_else(|| panic!("no records line: {}", o.stdout));
    assert!(line.contains("(only those that exist)"), "{line}");
    assert!(
        line.contains(&format!("{} (missing)", pit.display())),
        "{line}"
    );
    assert!(
        line.contains(&format!("{} (missing)", mem.display())),
        "{line}"
    );
    assert!(!dir.exists(), "bnt made projects/");
    // with a file, "exists"
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&pit, "- symptom — cause: x — avoid: y\n").unwrap();
    let o = out_next(&mut s.lead());
    assert!(
        o.stdout.contains(&format!("{} (exists)", pit.display())),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains(&format!("{} (missing)", mem.display())),
        "{}",
        o.stdout
    );
    assert!(!mem.exists(), "bnt made memory.md");
    // the end (scratch, all verified -> final-ready): the guidance to write
    add_task(&s, "a", 0, false);
    reported_and_verified(&s, "a", 0, now() - 1000);
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains("- <symptom> — cause: <…> — avoid: <…>"),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains(&pit.display().to_string()),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.contains(&mem.display().to_string()),
        "{}",
        o.stdout
    );
    // awaiting final (before finish): the same guidance
    s.db()
        .execute(
            "UPDATE jobs SET state='awaiting_final' WHERE name=?1",
            [JOB],
        )
        .unwrap();
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: awaiting-final"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("avoid: <…>"), "{}", o.stdout);
    assert!(!mem.exists(), "bnt made memory.md");
    {
        // a repo job: the start shows the guidance to read, the end does not ask to write pitfalls.md
        let s = Sandbox::seeded();
        set_project(&s, "banto-cli");
        as_repo(&s);
        let o = out_next(&mut s.lead());
        assert!(o.stdout.contains(names::PROJECT_PITFALLS), "{}", o.stdout);
        add_task(&s, "a", 0, false);
        set_task(&s, "a", "merged_at=1");
        let o = out_next(&mut s.lead());
        assert!(
            first_line(&o).starts_with("Phase: final-ready"),
            "{}",
            o.stdout
        );
        assert!(!o.stdout.contains("avoid: <…>"), "{}", o.stdout);
        // project none: neither at the start nor at the end
        let s = Sandbox::seeded();
        let o = out_next(&mut s.lead());
        assert!(first_line(&o).starts_with("Phase: start"), "{}", o.stdout);
        assert!(!o.stdout.contains(names::PROJECTS_DIR), "{}", o.stdout);
        add_task(&s, "a", 0, false);
        reported_and_verified(&s, "a", 0, now() - 1000);
        let o = out_next(&mut s.lead());
        assert!(
            first_line(&o).starts_with("Phase: final-ready"),
            "{}",
            o.stdout
        );
        assert!(!o.stdout.contains(names::PROJECT_PITFALLS), "{}", o.stdout);
        assert!(!o.stdout.contains("avoid: <…>"), "{}", o.stdout);
    }
}

// ---------------------------------------------------------------- record checks

/// The banto's job (read and done, so next does not stop at the message phase)
fn put_request(s: &Sandbox, body: &str) {
    s.db()
        .execute(
            "INSERT INTO messages(job, kind, sender, recipient, body, created_at, read_at, done_at) VALUES (?1, 'request', 'banto', 'lead', ?2, ?3, ?3, ?3)",
            rusqlite::params![JOB, body, now()],
        )
        .unwrap();
}

fn put_declare_paths(s: &Sandbox, paths: &[&str]) {
    s.db()
        .execute(
            "INSERT INTO declares(job, paths, shared) VALUES (?1, ?2, '[]')",
            rusqlite::params![JOB, serde_json::to_string(paths).unwrap()],
        )
        .unwrap();
}

fn write_record(path: &std::path::Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

#[test]
fn lead_next_start_shows_record_lines_matching_the_request_keys() {
    let s = Sandbox::seeded();
    set_project(&s, "claude-home");
    let dir = project_dir(&s, "claude-home");
    let pit = dir.join(names::PROJECT_PITFALLS);
    let mem = dir.join(names::PROJECT_MEMORY);
    put_request(
        &s,
        "fix the delivery in `deliver.rs`. Look at src/flow.rs. `ab` is a short key\n```\na code block\n```\n",
    );
    put_declare_paths(&s, &["docs/probes/**", "tests/*.rs"]);
    write_record(
        &pit,
        "# Pitfalls\n\
         - delivery stops — cause: the wait in deliver.rs — avoid: x\n\
         - cleanup fails — cause: cleanup in src/flow.rs — avoid: y\n\
         - matches by name only — cause: another place in flow.rs — avoid: z\n\
         - writing a probe — cause: where docs/probes goes — avoid: w\n\
         - adding tests — cause: the rules of tests — avoid: v\n\
         - the abc table — cause: unrelated — avoid: u\n\
         - an unrelated line — cause: none — avoid: t\n",
    );
    write_record(&mem, "- rule: unrelated\n");
    let o = out_next(&mut s.lead());
    assert!(first_line(&o).starts_with("Phase: start"), "{}", o.stdout);
    for want in [
        "cause: the wait in deliver.rs",
        "cause: cleanup in src/flow.rs",
        "cause: another place in flow.rs",
        "cause: where docs/probes goes",
        "cause: the rules of tests",
    ] {
        assert!(o.stdout.contains(want), "{want}: {}", o.stdout);
    }
    // short keys (`ab`, `.rs`), the heading and unrelated lines are not shown
    assert!(!o.stdout.contains("the abc table"), "{}", o.stdout);
    assert!(!o.stdout.contains("an unrelated line"), "{}", o.stdout);
    assert!(!o.stdout.contains("# Pitfalls"), "{}", o.stdout);
    assert!(!o.stdout.contains("a code block"), "{}", o.stdout);
    let keys = o
        .stdout
        .lines()
        .find(|l| l.contains("Keys for related lines"))
        .unwrap_or_else(|| panic!("no keys line: {}", o.stdout));
    assert!(!keys.contains("ab, ") && !keys.ends_with("ab"), "{keys}");
    // the path of the full text
    assert!(
        o.stdout.contains(&format!("full text: {}", pit.display())),
        "{}",
        o.stdout
    );
    // memory.md has no hits
    assert!(
        o.stdout
            .contains(&format!("no hits (full text: {})", mem.display())),
        "{}",
        o.stdout
    );
}

#[test]
fn lead_next_start_cuts_record_lines_at_the_limit() {
    let s = Sandbox::seeded();
    set_project(&s, "claude-home");
    let pit = project_dir(&s, "claude-home").join(names::PROJECT_PITFALLS);
    let mem = project_dir(&s, "claude-home").join(names::PROJECT_MEMORY);
    put_request(&s, "fix `deliver.rs`");
    let limit = banto_cli::recordcheck::LINES_PER_FILE;
    let total = limit + 5;
    let body: String = (0..total)
        .map(|i| format!("- row{i:02} — cause: deliver.rs — avoid: x\n"))
        .collect();
    write_record(&pit, &body);
    let o = out_next(&mut s.lead());
    assert!(first_line(&o).starts_with("Phase: start"), "{}", o.stdout);
    let shown = o
        .stdout
        .lines()
        .filter(|l| l.contains("cause: deliver.rs"))
        .count();
    assert_eq!(shown, limit, "{}", o.stdout);
    assert!(
        o.stdout.contains(&format!("row{:02}", limit - 1)),
        "{}",
        o.stdout
    );
    assert!(
        !o.stdout.contains(&format!("row{limit:02}")),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout
            .contains(&format!("5 more lines (full text: {})", pit.display())),
        "{}",
        o.stdout
    );
    // a missing file (memory.md) as before (the path and "missing" only; no "no hits")
    assert!(
        o.stdout.contains(&format!("{} (missing)", mem.display())),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("no hits"), "{}", o.stdout);
}

#[test]
fn lead_next_start_without_usable_keys_says_no_hits() {
    // only short keys (`ab`, a/b): no line matches
    let s = Sandbox::seeded();
    set_project(&s, "claude-home");
    let pit = project_dir(&s, "claude-home").join(names::PROJECT_PITFALLS);
    put_request(&s, "look at `ab` and a/b");
    write_record(&pit, "- ab fails — cause: a/b — avoid: x\n");
    let o = out_next(&mut s.lead());
    assert!(
        o.stdout
            .contains(&format!("no hits (full text: {})", pit.display())),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("ab fails"), "{}", o.stdout);
}

#[test]
fn lead_next_before_final_warns_records_not_updated_in_this_request() {
    let s = Sandbox::seeded();
    set_project(&s, "claude-home");
    let dir = project_dir(&s, "claude-home");
    let pit = dir.join(names::PROJECT_PITFALLS);
    let mem = dir.join(names::PROJECT_MEMORY);
    add_task(&s, "a", 0, false);
    reported_and_verified(&s, "a", 0, now() - 1000);
    // missing: both
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
    let warns = |o: &Out| -> Vec<String> {
        o.stdout
            .lines()
            .filter(|l| l.contains("not updated in this job"))
            .map(str::to_string)
            .collect()
    };
    let w = warns(&o);
    assert_eq!(w.len(), 2, "{}", o.stdout);
    assert!(w[0].contains(&pit.display().to_string()), "{w:?}");
    assert!(w[1].contains(&mem.display().to_string()), "{w:?}");
    assert!(w.iter().all(|l| l.contains("missing")), "{w:?}");
    // an old pitfalls.md (from before the job started) and a new memory.md
    write_record(&pit, "- old — cause: x — avoid: y\n");
    set_mtime(&pit, OLD_MTIME);
    write_record(&mem, "- rule\n");
    let o = out_next(&mut s.lead());
    let w = warns(&o);
    assert_eq!(w.len(), 1, "{}", o.stdout);
    assert!(w[0].contains(&pit.display().to_string()), "{w:?}");
    assert!(w[0].contains("(fix: "), "{w:?}");
    // the same while awaiting final
    s.db()
        .execute(
            "UPDATE jobs SET state='awaiting_final' WHERE name=?1",
            [JOB],
        )
        .unwrap();
    let o = out_next(&mut s.lead());
    assert_eq!(warns(&o).len(), 1, "{}", o.stdout);
    // both new: nothing shown
    std::fs::write(&pit, "- new — cause: x — avoid: y\n").unwrap();
    let o = out_next(&mut s.lead());
    assert!(warns(&o).is_empty(), "{}", o.stdout);
}

/// The reason of final-ready follows the counts of merged and discarded. When all are discarded there is nothing to integrate, and verify --integration and PR are not suggested
#[test]
fn final_ready_counts_merged_and_discarded() {
    // all merged
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 0, false);
    add_task(&s, "b", 0, false);
    set_task(&s, "a", "merged_at=1");
    set_task(&s, "b", "merged_at=2");
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).contains("all 2 tasks merged"),
        "{}",
        o.stdout
    );

    // merged and discarded mixed: shows the counts and still suggests the integration verify
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 0, false);
    add_task(&s, "b", 1, false);
    set_task(&s, "a", "merged_at=1");
    set_task(&s, "b", "removed_at=2");
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
    assert!(
        first_line(&o).contains("merged 1, discarded 1"),
        "{}",
        o.stdout
    );
    assert!(!first_line(&o).contains("tasks merged"), "{}", o.stdout);
    assert!(
        last_line(&o).contains(&format!("{} verify --integration", names::BIN)),
        "{}",
        o.stdout
    );

    // all discarded: nothing to integrate; verify --integration, PR and sync are not suggested
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 0, false);
    add_task(&s, "b", 1, false);
    set_task(&s, "a", "removed_at=1");
    set_task(&s, "b", "removed_at=2");
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
    assert!(
        first_line(&o).contains("all 2 tasks discarded"),
        "{}",
        o.stdout
    );
    assert!(
        first_line(&o).contains("nothing to integrate"),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("tasks merged"), "{}", o.stdout);
    assert!(!o.stdout.contains("--integration"), "{}", o.stdout);
    assert!(!o.stdout.contains("help pr"), "{}", o.stdout);
    assert!(!o.stdout.contains(" sync"), "{}", o.stdout);
    assert!(last_line(&o).contains("post final"), "{}", o.stdout);
    // the final-ready of a job without an integration branch (scratch) also follows the counts of verified and
    // discarded. When all are discarded, final asks how to close
    {
        // mixed: verified 1, discarded 1
        let s = Sandbox::seeded();
        add_task(&s, "a", 0, false);
        add_task(&s, "b", 1, false);
        reported_and_verified(&s, "a", 0, now() - 1000);
        set_task(&s, "b", "removed_at=2");
        let o = out_next(&mut s.lead());
        assert!(
            first_line(&o).starts_with("Phase: final-ready"),
            "{}",
            o.stdout
        );
        assert!(
            first_line(&o).contains("verified 1, discarded 1"),
            "{}",
            o.stdout
        );
        assert!(!first_line(&o).contains("tasks verified"), "{}", o.stdout);
        assert!(last_line(&o).contains("post final"), "{}", o.stdout);

        // all discarded
        let s = Sandbox::seeded();
        add_task(&s, "a", 0, false);
        set_task(&s, "a", "removed_at=1");
        let o = out_next(&mut s.lead());
        assert!(
            first_line(&o).starts_with("Phase: final-ready"),
            "{}",
            o.stdout
        );
        assert!(
            first_line(&o).contains("all 1 tasks discarded"),
            "{}",
            o.stdout
        );
        assert!(!o.stdout.contains("verified"), "{}", o.stdout);
        assert!(!o.stdout.contains("--integration"), "{}", o.stdout);
        assert!(last_line(&o).contains("how to close"), "{}", o.stdout);
        assert!(last_line(&o).contains("post final"), "{}", o.stdout);
    }
    // the final-ready of a machine job outside git also follows the counts of recorded and discarded. When all are
    // discarded, final asks how to close
    {
        let nogit = |s: &Sandbox| {
            let conf = s.dir.join("conf");
            std::fs::create_dir_all(&conf).unwrap();
            s.db()
            .execute(
                "UPDATE jobs SET kind='machine', repo=?1, branch='bnt/x', base='main' WHERE name=?2",
                rusqlite::params![conf.display().to_string(), JOB],
            )
            .unwrap();
        };
        // mixed: recorded 1, discarded 1
        let s = Sandbox::seeded();
        nogit(&s);
        add_task(&s, "a", 0, false);
        add_task(&s, "b", 0, false);
        set_task(&s, "a", "merged_at=1");
        set_task(&s, "b", "removed_at=2");
        let o = out_next(&mut s.lead());
        assert!(
            first_line(&o).starts_with("Phase: final-ready"),
            "{}",
            o.stdout
        );
        assert!(first_line(&o).contains("outside git"), "{}", o.stdout);
        assert!(
            first_line(&o).contains("verified 1, discarded 1"),
            "{}",
            o.stdout
        );
        assert!(last_line(&o).contains("how to undo"), "{}", o.stdout);

        // all discarded
        let s = Sandbox::seeded();
        nogit(&s);
        add_task(&s, "a", 0, false);
        set_task(&s, "a", "removed_at=1");
        let o = out_next(&mut s.lead());
        assert!(
            first_line(&o).starts_with("Phase: final-ready"),
            "{}",
            o.stdout
        );
        assert!(
            first_line(&o).contains("all 1 tasks discarded"),
            "{}",
            o.stdout
        );
        assert!(!o.stdout.contains("--integration"), "{}", o.stdout);
        assert!(last_line(&o).contains("how to close"), "{}", o.stdout);
        assert!(last_line(&o).contains("post final"), "{}", o.stdout);
    }
}

// ---------------------------------------------------------------- briefs not launched yet

fn briefs_dir(s: &Sandbox) -> std::path::PathBuf {
    s.root()
        .join(names::JOBS_DIR)
        .join(JOB)
        .join(names::BRIEFS_DIR)
}

/// Writes a brief to briefs/<task>.md (WAVE optional)
fn write_brief(s: &Sandbox, task: &str, wave: Option<i64>) {
    let mut b = "GOAL: something\nSCOPE: Paths: src/**\nACCEPTANCE:\n- passes\nVERIFY: mise run ci\nSETUP: none\nREVIEW: no\n".to_string();
    if let Some(w) = wave {
        b.push_str(&format!("WAVE: {w}\n"));
    }
    s.write_brief(task, &b);
}

fn drop_events(s: &Sandbox) -> Vec<String> {
    let db = s.db();
    let mut st = db
        .prepare("SELECT json_extract(data, '$.task') FROM events WHERE json_extract(data, '$.op')=?1 ORDER BY seq")
        .unwrap();
    st.query_map([names::OP_BRIEF_DROP], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<String>>>()
        .unwrap()
}

/// Even with wave 1 merged, a wave 2 brief in briefs/ not launched with bnt worker keeps final-ready away and shows bnt worker
#[test]
fn next_counts_unstarted_briefs_before_final_ready() {
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 1, false);
    set_task(&s, "a", "merged_at=1, worker='x-a'");
    write_brief(&s, "a", Some(1));
    write_brief(&s, "b", Some(2));
    write_brief(&s, "c", Some(3));
    // files that are not briefs are not counted
    std::fs::write(briefs_dir(&s).join("README.md"), "note\n").unwrap();
    std::fs::write(briefs_dir(&s).join("notes.txt"), "note\n").unwrap();
    std::fs::write(briefs_dir(&s).join("Bad_Name.md"), "note\n").unwrap();
    let o = out_next(&mut s.lead());
    assert!(!o.stdout.contains("final-ready"), "{}", o.stdout);
    assert_eq!(
        last_line(&o),
        format!("Next: {} worker b", names::BIN),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("- b: "), "{}", o.stdout);
    assert!(o.stdout.contains("- c: later wave"), "{}", o.stdout);
    // a, already launched with bnt worker, is not counted twice
    assert_eq!(o.stdout.matches("- a: ").count(), 1, "{}", o.stdout);
    assert!(!o.stdout.contains("README"), "{}", o.stdout);
    assert!(!o.stdout.contains("notes"), "{}", o.stdout);
    assert!(!o.stdout.contains("Bad_Name"), "{}", o.stdout);
}

/// With several not launched, from the smallest wave (no WAVE is 0); the same wave is listed together
#[test]
fn next_unstarted_briefs_smallest_wave_first() {
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 1, false);
    set_task(&s, "a", "merged_at=1, worker='x-a'");
    write_brief(&s, "d", Some(3));
    write_brief(&s, "b", Some(2));
    write_brief(&s, "e", Some(2));
    let o = out_next(&mut s.lead());
    assert!(o.stdout.contains("wave 2"), "{}", o.stdout);
    assert!(
        o.stdout.lines().any(|l| l.starts_with("- b: has a brief (")
            && l.ends_with(&format!("→ {} worker b", names::BIN))),
        "{}",
        o.stdout
    );
    assert!(
        o.stdout.lines().any(|l| l.starts_with("- e: has a brief (")
            && l.ends_with(&format!("→ {} worker e", names::BIN))),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("- d: later wave"), "{}", o.stdout);
    // a brief without WAVE is wave 0 and comes first
    write_brief(&s, "z", None);
    let o = out_next(&mut s.lead());
    assert_eq!(
        last_line(&o),
        format!("Next: {} worker z", names::BIN),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains("- b: later wave"), "{}", o.stdout);
    // without tasks (start) too, a brief shows bnt worker
    let s = Sandbox::seeded();
    as_repo(&s);
    write_brief(&s, "q", Some(2));
    write_brief(&s, "p", Some(1));
    let o = out_next(&mut s.lead());
    assert_eq!(
        last_line(&o),
        format!("Next: {} worker p", names::BIN),
        "{}",
        o.stdout
    );
}

/// A brief dropped with bnt task drop is not counted by next (it does not hold final-ready). A record stays in events
#[test]
fn task_drop_removes_unstarted_brief_from_next() {
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 1, false);
    set_task(&s, "a", "merged_at=1, worker='x-a'");
    write_brief(&s, "b", Some(2));
    let o = run(
        s.lead()
            .args(["task", "drop", "b", "--why", "not needed any more"]),
        None,
    );
    o.ok();
    assert!(first_line(&o).contains("b"), "{}", o.stdout);
    assert_eq!(drop_events(&s), vec!["b".to_string()]);
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
    // the second time does nothing (no more records)
    let o = run(s.lead().args(["task", "drop", "b"]), None);
    o.ok();
    assert_eq!(drop_events(&s).len(), 1);
    // a name without a brief, and a task already launched with bnt worker, are refused
    let o = run(s.lead().args(["task", "drop", "nope"]), None);
    assert_ne!(o.code, 0, "{}", o.stdout);
    write_brief(&s, "a", Some(1));
    let o = run(s.lead().args(["task", "drop", "a"]), None);
    assert_ne!(o.code, 0, "{}", o.stdout);
    assert!(o.stderr.contains("cleanup"), "{}", o.stderr);
    assert_eq!(drop_events(&s).len(), 1);
    // the lead only
    write_brief(&s, "c", Some(2));
    let o = run(s.banto().args(["task", "drop", "c"]), None);
    assert_ne!(o.code, 0, "{}", o.stdout);
}

/// A brief that breaks the format is not silently skipped; next shows its name and the fix. drop takes it out
#[test]
fn next_reports_malformed_brief_and_drop_clears_it() {
    let s = Sandbox::seeded();
    as_repo(&s);
    add_task(&s, "a", 1, false);
    set_task(&s, "a", "merged_at=1, worker='x-a'");
    std::fs::create_dir_all(briefs_dir(&s)).unwrap();
    std::fs::write(briefs_dir(&s).join("x.md"), "GOAL: something\nWAVE: abc\n").unwrap();
    let o = out_next(&mut s.lead());
    assert!(!o.stdout.contains("final-ready"), "{}", o.stdout);
    assert!(o.stdout.contains("x"), "{}", o.stdout);
    assert!(o.stdout.contains("breaks the format"), "{}", o.stdout);
    assert!(o.stdout.contains("WAVE:"), "{}", o.stdout);
    assert!(
        o.stdout.contains(&format!("{} task drop x", names::BIN)),
        "{}",
        o.stdout
    );
    let o = run(s.lead().args(["task", "drop", "x"]), None);
    o.ok();
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
}

// ---------------------------------------------------------------- how to ask

/// Has the banto's inbox show one question and returns the "How to ask" line
fn ask_style_of_inbox(s: &Sandbox, channel: Option<&str>) -> String {
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let mut c = s.banto();
    if let Some(ch) = channel {
        c.env(names::env_var(names::ASK_CHANNEL), ch);
    }
    let o = run(c.arg("inbox"), None);
    o.ok();
    o.stdout
        .lines()
        .find(|l| l.starts_with("How to ask (config [ask])"))
        .unwrap_or_else(|| panic!("no How to ask line: {}", o.stdout))
        .to_string()
}

/// Has the banto's inbox show one question and returns the "How to ask" line with the step lines under it
fn ask_steps_of_inbox(s: &Sandbox, channel: &str) -> String {
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let o = run(
        s.banto()
            .env(names::env_var(names::ASK_CHANNEL), channel)
            .arg("inbox"),
        None,
    );
    o.ok();
    let mut lines = o
        .stdout
        .lines()
        .skip_while(|l| !l.starts_with("How to ask (config [ask])"));
    let head = lines
        .next()
        .unwrap_or_else(|| panic!("no How to ask line: {}", o.stdout));
    std::iter::once(head)
        .chain(lines.take_while(|l| l.starts_with("  ")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The dialog way: inbox shows how to build the answer line, and not the ledger way's withdraw
#[test]
fn inbox_shows_only_dialog_steps_for_dialog_way() {
    let s = Sandbox::seeded();
    let steps = ask_steps_of_inbox(&s, "dialog");
    assert!(steps.contains("show <ID> --answer-line"), "{steps}");
    assert!(!steps.contains("ask withdraw"), "{steps}");
}

/// The ledger way (an SDK banto with `[ask] channel = ledger`): inbox shows how to withdraw an ask, and not the dialog
/// way's answer line
#[test]
fn inbox_shows_only_ledger_steps_for_ledger_way() {
    let s = Sandbox::seeded();
    as_sdk_banto(&s);
    let steps = ask_steps_of_inbox(&s, "ledger");
    assert!(steps.contains("ask withdraw a<N>"), "{steps}");
    assert!(!steps.contains("--answer-line"), "{steps}");
}

/// Puts an open surface sdk conversation on the registered banto's terminal (the owner pid is the test itself; it is alive, so not lost)
fn as_sdk_banto(s: &Sandbox) {
    s.db()
        .execute(
            "INSERT INTO convs(session_id, term, job, role, surface, epoch, cwd, owner_pid, state, state_at)
             VALUES ('sid-guide', ?1, NULL, 'banto', 'sdk', 1, '/work', ?2, 'idle', 1)",
            rusqlite::params![BANTO_TERM, std::process::id()],
        )
        .unwrap();
}

/// Even with `[ask] channel = ledger`, the How to ask line of a terminal banto stays AskUserQuestion. For an SDK banto it
/// becomes the `bnt ask --ref <ID>` line
#[test]
fn ask_style_line_follows_banto_surface_on_ledger_channel() {
    let s = Sandbox::seeded();
    let term = ask_style_of_inbox(&s, Some("ledger"));
    assert!(term.contains("AskUserQuestion"), "{term}");
    assert!(!term.contains("bnt ask --ref"), "{term}");
    as_sdk_banto(&s);
    let sdk = ask_style_of_inbox(&s, Some("ledger"));
    assert!(sdk.contains("bnt ask --ref <ID>"), "{sdk}");
    assert!(!sdk.contains("with AskUserQuestion"), "{sdk}");
}

/// With the default config (no [ask] channel), the How to ask line of an SDK banto too is the AskUserQuestion way
/// (the ask-ledger mark of the feature table; the default stays dialog until the UI has the cards)
// reach-default: ask-ledger
#[test]
fn ask_style_line_stays_dialog_by_default_for_sdk_banto() {
    let s = Sandbox::seeded();
    as_sdk_banto(&s);
    let l = ask_style_of_inbox(&s, None);
    assert!(l.contains("AskUserQuestion"), "{l}");
    assert!(!l.contains("bnt ask --ref"), "{l}");
}

/// The next of the phases that write final has the language line (it reaches a long session started before the line existed too)
#[test]
fn lead_next_before_final_carries_user_lang() {
    let s = Sandbox::seeded();
    let rule = banto_cli::config::USER_LANG_RULE.replace("{lang}", "ja");
    let o = out_next(&mut s.lead());
    assert!(first_line(&o).starts_with("Phase: start"), "{}", o.stdout);
    assert!(!o.stdout.contains(&rule), "{}", o.stdout);
    add_task(&s, "a", 0, false);
    reported_and_verified(&s, "a", 0, now() - 1000);
    let o = out_next(&mut s.lead());
    assert!(
        first_line(&o).starts_with("Phase: final-ready"),
        "{}",
        o.stdout
    );
    assert!(o.stdout.contains(&rule), "{}", o.stdout);
}

/// The lead declares a wider scope (bnt posts a declaration info to the banto), the banto answers it with `answer`, and
/// the lead reads the answer. Returns the lead's next after that.
fn next_after_declare_answer(answer: &str) -> Out {
    let s = Sandbox::seeded();
    run(s.lead().args(["declare", "--paths", "src"]), None).ok();
    let d: i64 = s
        .db()
        .query_row(
            "SELECT id FROM messages WHERE job=?1 AND kind='info' AND sender='lead'",
            [JOB],
            |r| r.get(0),
        )
        .unwrap();
    run(s.banto().arg("inbox"), None).ok();
    run(
        s.banto().args(["post", "answer", &d.to_string()]),
        Some(answer),
    )
    .ok();
    run(s.lead().arg("inbox"), None).ok();
    out_next(&mut s.lead())
}

/// After the answer "hold and end" to its declaration info, the lead's next tells it to stop with finish hold.
#[test]
fn lead_next_after_declare_answer_hold_and_end_says_finish_hold() {
    let o = next_after_declare_answer(names::DECLARE_ANSWERS[1]);
    assert!(
        o.stdout.contains(&format!("{} finish hold", names::BIN)),
        "{}",
        o.stdout
    );
}

/// After the answer "continue", the lead's next goes on as before (no finish hold).
#[test]
fn lead_next_after_declare_answer_continue_goes_on() {
    let o = next_after_declare_answer(names::DECLARE_ANSWERS[0]);
    assert!(!o.stdout.contains("finish hold"), "{}", o.stdout);
    assert!(o.stdout.contains("no tasks yet"), "{}", o.stdout);
}
