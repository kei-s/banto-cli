//! scripts/guide-reads on a hand-written projects folder and guides folder: the role of each session and the reads of
//! each guide that it counts.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use common::{Sandbox, path_with_git};
use serde_json::{Value, json};

fn user(text: &str) -> Value {
    json!({"type": "user", "isSidechain": false, "message": {"role": "user", "content": text}})
}

fn tool_use(id: &str, name: &str, input: &Value) -> Value {
    json!({"type": "assistant", "isSidechain": false,
        "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
}

fn tool_result(id: &str, bytes: usize) -> Value {
    json!({"type": "user", "isSidechain": false,
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": "x".repeat(bytes)}]}})
}

fn write_session(dir: &Path, name: &str, lines: &[Value]) {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join(name), text).unwrap();
}

/// The rows of the table: guide -> its columns after the name
fn rows(out: &str) -> HashMap<String, Vec<String>> {
    out.lines()
        .skip(2)
        .map(|l| {
            let mut w = l.split_whitespace().map(str::to_string);
            (w.next().unwrap(), w.collect())
        })
        .collect()
}

/// A lead that cats lead.md, a worker that Reads worker.md twice (each result longer than the guide) and greps it once,
/// a banto whose instructions load banto.md from the banto home, and a session with no role
#[test]
fn counts_the_reads_of_each_role() {
    let s = Sandbox::new();
    let guides = s.dir.join("guides");
    let home_dir = s.dir.join(".local/state/banto/banto/home");
    let projects = s.dir.join("projects");
    let proj = projects.join("-home-user-project");
    for d in [&guides, &home_dir, &proj] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(guides.join("lead.md"), "l".repeat(400)).unwrap();
    std::fs::write(guides.join("worker.md"), "w".repeat(200)).unwrap();
    std::fs::write(guides.join("banto.md"), "b".repeat(80)).unwrap();
    std::fs::write(home_dir.join("banto.md"), "b".repeat(80)).unwrap();
    let g = guides.display();

    write_session(
        &proj,
        "a.jsonl",
        &[
            user("You are the bnt lead. Start."),
            tool_use(
                "t1",
                "Bash",
                &json!({"command": format!("cat {g}/lead.md")}),
            ),
            tool_result("t1", 400),
        ],
    );
    write_session(
        &proj,
        "b.jsonl",
        &[
            user("You are the bnt worker. Start."),
            tool_use(
                "t1",
                "Read",
                &json!({"file_path": format!("{g}/worker.md")}),
            ),
            tool_result("t1", 300),
            tool_use(
                "t2",
                "Bash",
                &json!({"command": format!("grep -n wait {g}/worker.md")}),
            ),
            tool_result("t2", 50),
            tool_use(
                "t3",
                "Read",
                &json!({"file_path": format!("{g}/worker.md")}),
            ),
            tool_result("t3", 300),
        ],
    );
    write_session(
        &proj,
        "c.jsonl",
        &[
            json!({"type": "attachment", "isSidechain": false, "attachment": {"type": "instructions",
                "files": [{"path": home_dir.join("banto.md"), "type": "Project", "content": "b".repeat(80)}]}}),
            user("hello"),
        ],
    );
    write_session(
        &proj,
        "d.jsonl",
        &[
            user("hello"),
            tool_use("t1", "Read", &json!({"file_path": format!("{g}/lead.md")})),
            tool_result("t1", 400),
        ],
    );

    let o = Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/guide-reads"))
        .env_clear()
        .env("HOME", &s.dir)
        .env("PATH", path_with_git())
        .arg("--projects")
        .arg(&projects)
        .arg("--guides")
        .arg(&guides)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    let r = rows(&out);
    // bytes ~tok | banto: n % reads/s tok/s | lead: … | worker: … | reviewer: … (no sessions)
    let want = |cols: &[&str]| cols.iter().map(|c| c.to_string()).collect::<Vec<_>>();
    assert_eq!(
        r["lead.md"],
        want(&[
            "400", "100", "0", "0%", "0.00", "0", "1", "100%", "1.00", "100", "0", "0%", "0.00",
            "0", "0", "-", "-", "-"
        ]),
        "{out}"
    );
    assert_eq!(
        r["worker.md"],
        want(&[
            "200", "50", "0", "0%", "0.00", "0", "0", "0%", "0.00", "0", "1", "100%", "2.00",
            "100", "0", "-", "-", "-"
        ]),
        "{out}"
    );
    assert_eq!(
        r["banto.md"],
        want(&[
            "80", "20", "1", "100%", "1.00", "20", "0", "0%", "0.00", "0", "0", "0%", "0.00", "0",
            "0", "-", "-", "-"
        ]),
        "{out}"
    );
}
