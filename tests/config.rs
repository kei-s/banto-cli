//! The personal config (`~/.config/banto/config.toml`): where it is read from, reading key by key, the warnings and
//! NG lines of doctor, and the merged always-ask list (SessionStart hook, the banto's inbox, help ask-rules). HOME is
//! throwaway; the real ~/.config is never touched.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use banto_cli::config::ASK_ITEMS;
use banto_cli::names;
use common::*;
use serde_json::Value;

const ALL: &str = "external-publish, data-delete, main-merge, claude-home-deploy, billing, secrets-perms, repo-settings, pr-create, other-decisions";

fn doctor(s: &Sandbox, extra: &[(&str, &str)]) -> Out {
    s.hc();
    let mut c = s.cmd();
    s.with_hc(&mut c);
    // the variable that stops the built-in nudge, so its doctor warning does not mix with the config warnings
    c.env("CLAUDE_CODE_SILENT_TURN_REMINDER", "0");
    for (k, v) in extra {
        c.env(k, v);
    }
    run(c.arg("doctor"), None)
}

fn line<'a>(o: &'a Out, prefix: &str) -> &'a str {
    o.stdout
        .lines()
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no {prefix} line:\n{}", o.stdout))
}

fn asks(o: &Out) -> String {
    line(o, "Always-ask: ")["Always-ask: ".len()..].to_string()
}

fn without(ids: &[&str]) -> String {
    ASK_ITEMS
        .iter()
        .map(|a| a.id)
        .filter(|id| !ids.contains(id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The additionalContext of the SessionStart hook of a lead or a worker (no binding)
fn hook_context(c: &mut Command, source: &str) -> String {
    let o = run(
        c.args(["hook", "session-start"]),
        Some(&serde_json::json!({"session_id": "S1", "source": source}).to_string()),
    );
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).expect(&o.stdout);
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string()
}

fn lead_hook(s: &Sandbox) -> Command {
    let mut c = s.cmd();
    c.env(names::env_var("ROLE"), "lead")
        .env(names::env_var("JOB"), JOB);
    c
}

// (1) no file -> defaults (ask everything)
#[test]
fn no_file_means_defaults() {
    let s = Sandbox::new();
    let o = doctor(&s, &[]);
    o.ok();
    assert!(
        line(&o, "Config: ").contains(&s.config_path().display().to_string())
            && line(&o, "Config: ").contains("missing"),
        "{}",
        o.stdout
    );
    assert_eq!(asks(&o), ALL);
    assert_eq!(line(&o, "Not asked: "), "Not asked: none");
    assert!(line(&o, "Default models: ").contains("worker sonnet, reviewer opus"));
    let l = line(&o, "Limits: ");
    assert!(
        l.contains("wave 2 (")
            && l.contains("free space 100 MB (")
            && l.contains("worktree free space 2048 MB ("),
        "{l}"
    );
    assert!(!o.stdout.contains("Warning"), "{}", o.stdout);
    // help config only prints the template (it makes no file; the unit tests of src/config.rs check the template)
    run(s.cmd().args(["help", "config"]), None).ok();
    assert!(!s.config_path().exists());
    // help ask-rules prints the nine IDs and their descriptions
    let h = run(s.cmd().args(["help", names::HELP_ASK_RULES]), None);
    h.ok();
    for a in ASK_ITEMS {
        assert!(
            h.stdout.contains(a.id) && h.stdout.contains(a.what),
            "{}",
            a.id
        );
    }
}

// help ask-rules says when each flow approval of post answer --approve is needed (issue #18: discard was missing)
#[test]
fn help_ask_rules_lists_every_flow_approval() {
    let s = Sandbox::new();
    let h = run(s.cmd().args(["help", names::HELP_ASK_RULES]), None);
    h.ok();
    for name in ["pr", "merge", "discard", "install"] {
        assert!(
            h.stdout
                .lines()
                .any(|l| l.starts_with(&format!("- {name} ("))),
            "{name}: {}",
            h.stdout
        );
    }
}

// (2) removing one ID keeps the other IDs and the other keys
#[test]
fn removing_one_id_keeps_other_ids_and_keys() {
    let s = Sandbox::new();
    s.write_config(
        "schema = 1\n[ask]\nremove = [\"pr-create\"]\n[models]\nworker = \"opus\"\n[limits]\nwave_parallel = 3\n",
    );
    let o = doctor(&s, &[]);
    o.ok();
    assert_eq!(asks(&o), without(&["pr-create"]));
    assert_eq!(line(&o, "Not asked: "), "Not asked: pr-create");
    assert!(line(&o, "Default models: ").contains("worker opus, reviewer opus"));
    assert!(line(&o, "Limits: ").contains("wave 3 (set)"));
    assert!(
        !o.stdout.contains("Warning") && !o.stdout.contains("NG"),
        "{}",
        o.stdout
    );
}

// (3) removing external-publish, data-delete or main-merge only warns (exit 0; there is no floor, they are removed)
#[test]
fn removing_publish_delete_merge_warns_but_exits_0() {
    let s = Sandbox::new();
    s.write_config(
        "schema = 1\n[ask]\nremove = [\n  \"external-publish\",\n  \"data-delete\",\n  \"main-merge\",\n]\n",
    );
    let o = doctor(&s, &[]);
    o.ok();
    for (id, l) in [
        ("external-publish", 4),
        ("data-delete", 5),
        ("main-merge", 6),
    ] {
        let w = o
            .stdout
            .lines()
            .find(|x| x.contains(&format!("{id} is removed")))
            .unwrap_or_else(|| panic!("no warning for {id}:\n{}", o.stdout));
        assert!(
            w.starts_with(&format!("Warning: {}:{l}: ", names::CONFIG_FILE)),
            "{w}"
        );
    }
    assert!(!o.stdout.contains("NG"), "{}", o.stdout);
    assert_eq!(
        asks(&o),
        without(&["external-publish", "data-delete", "main-merge"])
    );
}

// (4) a relative XDG_CONFIG_HOME is ignored ($HOME/.config); an absolute one without a file gives the defaults (no fall back to ~/.config)
#[test]
fn xdg_relative_is_ignored_and_absolute_without_file_is_defaults() {
    let s = Sandbox::new();
    s.write_config("[ask]\nremove = [\"billing\"]\n");
    let o = doctor(&s, &[("XDG_CONFIG_HOME", "rel/xdg")]);
    o.ok();
    assert_eq!(asks(&o), without(&["billing"]));
    let xdg = s.dir.join("xdg");
    std::fs::create_dir_all(&xdg).unwrap();
    let o = doctor(&s, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    o.ok();
    assert_eq!(asks(&o), ALL);
    let want = xdg.join(names::CONFIG_DIR).join(names::CONFIG_FILE);
    assert!(
        line(&o, "Config: ").contains(&want.display().to_string()),
        "{}",
        o.stdout
    );
    // with a file under an absolute XDG_CONFIG_HOME, only that file is read (not merged)
    std::fs::create_dir_all(want.parent().unwrap()).unwrap();
    std::fs::write(&want, "[ask]\nremove = [\"secrets-perms\"]\n").unwrap();
    let o = doctor(&s, &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
    assert_eq!(asks(&o), without(&["secrets-perms"]));
}

// (5) BANTO_CONFIG comes first. A missing file or a relative path is broken (doctor: NG; the others: defaults and a warning)
#[test]
fn banto_config_wins_and_missing_file_is_an_error() {
    let s = Sandbox::new();
    s.write_config("[ask]\nremove = [\"billing\"]\n");
    let other = s.dir.join("other.toml");
    std::fs::write(&other, "[ask]\nremove = [\"secrets-perms\"]\n").unwrap();
    let var = names::env_var("CONFIG");
    let xdg = s.dir.join("xdg");
    let o = doctor(
        &s,
        &[
            (&var, other.to_str().unwrap()),
            ("XDG_CONFIG_HOME", xdg.to_str().unwrap()),
        ],
    );
    o.ok();
    assert_eq!(asks(&o), without(&["secrets-perms"]));
    for bad in [
        s.dir.join("missing.toml").display().to_string(),
        "rel.toml".into(),
    ] {
        let o = doctor(&s, &[(&var, &bad)]);
        o.fails(5);
        assert!(
            o.stdout
                .lines()
                .any(|l| l.starts_with("NG: ") && l.contains(&var)),
            "{}",
            o.stdout
        );
        assert_eq!(asks(&o), ALL);
        // help ask-rules works with the defaults and warns
        let h = run(
            s.cmd()
                .env(&var, &bad)
                .args(["help", names::HELP_ASK_RULES]),
            None,
        );
        h.ok();
        assert!(h.stdout.contains("Warning: "), "{}", h.stdout);
    }
}

// (6) an unknown key is an NG with its line (and a fix); the other keys still apply
// (unknown ID and schema lines are covered by the unit tests in src/config.rs;
// unknown keys and the doctor output are not)
#[test]
fn unknown_keys_are_ng_with_lines_and_other_keys_live() {
    let s = Sandbox::new();
    s.write_config(
        "[ask]\nremove = [\"billing\"]\n[limits]\nwave_parallel = 3\nparallel = 5\n[colors]\n",
    );
    let o = doctor(&s, &[]);
    o.fails(5);
    let ng: Vec<&str> = o.stdout.lines().filter(|l| l.starts_with("NG: ")).collect();
    let f = names::CONFIG_FILE;
    for want in [
        format!("NG: {f}:5: unknown key [limits] parallel"),
        format!("NG: {f}:6: unknown key colors"),
    ] {
        assert!(
            ng.iter().any(|l| l.starts_with(&want)),
            "{want}\n{}",
            o.stdout
        );
    }
    assert!(ng.iter().all(|l| l.contains("(fix: ")), "{ng:?}");
    assert_eq!(asks(&o), without(&["billing"]));
    assert!(line(&o, "Limits: ").contains("wave 3"));
}

// broken TOML: doctor gives an NG with the line; inbox and hooks use the defaults (ask everything) and warn
#[test]
fn broken_toml_falls_back_to_defaults_with_a_warning() {
    let s = Sandbox::seeded();
    s.write_config("schema = 1\n[ask\nremove = [\"pr-create\"]\n");
    let o = doctor(&s, &[]);
    o.fails(5);
    assert!(
        o.stdout
            .lines()
            .any(|l| l.starts_with("NG: ") && l.contains("as TOML (line 2")),
        "{}",
        o.stdout
    );
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let i = run(s.banto().arg("inbox"), None);
    i.ok();
    assert!(i.stdout.contains("Warning: "), "{}", i.stdout);
    assert!(i.stdout.contains("- pr-create: "), "{}", i.stdout);
    let c = hook_context(&mut lead_hook(&s), "startup");
    assert!(
        c.contains("Warning: ") && c.contains("- pr-create: "),
        "{c}"
    );
}

// (8) the SessionStart output has the merged list (startup and compact), for workers too
#[test]
fn session_start_carries_the_composed_list() {
    let s = Sandbox::new();
    s.write_config("[ask]\nremove = [\"pr-create\", \"other-decisions\"]\n");
    for source in ["startup", "compact"] {
        let c = hook_context(&mut lead_hook(&s), source);
        let (asked, rest) = c
            .split_once("Not asked (removed in the config):")
            .expect(&c);
        assert!(asked.contains("Always-ask"), "{c}");
        assert!(asked.contains("takes precedence over CLAUDE.md"), "{c}");
        for id in without(&["pr-create", "other-decisions"]).split(", ") {
            assert!(asked.contains(&format!("- {id}: ")), "{id}: {c}");
        }
        assert!(!asked.contains("- pr-create: "), "{c}");
        assert!(
            rest.contains("- pr-create: ") && rest.contains("the URL in an info"),
            "{c}"
        );
        assert!(
            rest.contains("- other-decisions: ") && rest.contains("post info --decided"),
            "{c}"
        );
    }
    let mut worker = s.cmd();
    worker
        .env(names::env_var("ROLE"), "worker")
        .env(names::env_var("JOB"), JOB)
        .env(names::env_var("TASK"), "t1");
    assert!(hook_context(&mut worker, "startup").contains("- main-merge: "));
    // a session without a role gets nothing
    let o = run(
        s.cmd().args(["hook", "session-start"]),
        Some(r#"{"session_id":"S1","source":"startup"}"#),
    );
    o.ok();
    assert!(o.stdout.trim().is_empty(), "{}", o.stdout);
}

/// The user language: environment > config.toml > default ja. A value that is not a language tag falls back to ja with a warning
#[test]
fn session_start_carries_user_lang_and_falls_back_on_bad_tag() {
    let s = Sandbox::new();
    s.write_config("schema = 1\n[output]\nuser_lang = \"en\"\n");
    let c = hook_context(&mut lead_hook(&s), "startup");
    assert!(c.contains("User language: en. "), "{c}");
    let mut h = lead_hook(&s);
    h.env(names::env_var("USER_LANG"), "not a tag");
    let c = hook_context(&mut h, "startup");
    assert!(c.contains("User language: ja. "), "{c}");
    let var = names::env_var("USER_LANG");
    assert!(
        c.lines()
            .any(|l| l.starts_with("Warning") && l.contains(&var)),
        "{c}"
    );
}

fn banto_inbox_out(s: &Sandbox) -> Vec<String> {
    let o = run(s.banto().arg("inbox"), None);
    o.ok();
    let lines: Vec<String> = o.stdout.lines().map(String::from).collect();
    assert!(
        lines.last().unwrap().starts_with(names::NEXT_MARK),
        "{}",
        o.stdout
    );
    lines
}

fn has_full_list(lines: &[String]) -> bool {
    lines
        .iter()
        .any(|l| l.starts_with("Always-ask (") || l.starts_with("- main-merge: "))
}

fn short_line() -> String {
    format!("Always-ask: {} help ask-rules", names::BIN)
}

// The end of the banto's inbox (before `Next:`): the full list when the shown messages have a question or final; nothing
// for info only or none (--full: one guide line; a broken config still warns). A lead's inbox does not have it
#[test]
fn banto_inbox_ends_with_the_list() {
    let s = Sandbox::seeded();
    let one_line = |lines: &[String]| {
        assert!(!has_full_list(lines), "{lines:?}");
        assert!(!lines.contains(&short_line()), "{lines:?}");
        let o = run(s.banto().args(["inbox", "--full"]), None);
        o.ok();
        let full: Vec<String> = o.stdout.lines().map(String::from).collect();
        assert!(!has_full_list(&full), "{full:?}");
        assert_eq!(full[full.len() - 2], short_line(), "{full:?}");
    };
    // info only, and none
    run(s.lead().args(["post", "info"]), Some("notice")).ok();
    for _ in 0..2 {
        one_line(&banto_inbox_out(&s));
    }
    // the one guide line also warns when the config is broken
    s.write_config("schema = 1\n[ask\n");
    let lines = banto_inbox_out(&s);
    one_line(&lines);
    assert!(
        lines.iter().any(|l| l.starts_with("Warning: ")),
        "{lines:?}"
    );
    // question
    s.write_config("[ask]\nremove = [\"repo-settings\"]\n");
    run(
        s.lead().args(["post", "question"]),
        Some(&decisions_body(1, false)),
    )
    .ok();
    let lines = banto_inbox_out(&s);
    let at = lines
        .iter()
        .position(|l| l.starts_with("Always-ask ("))
        .unwrap_or_else(|| panic!("{lines:?}"));
    assert!(
        lines[at..]
            .iter()
            .any(|l| l.starts_with("- repo-settings: "))
    );
    assert!(!lines.contains(&short_line()), "{lines:?}");
    let h = run(s.lead().arg("inbox"), None);
    h.ok();
    assert!(!h.stdout.contains("Always-ask"), "{}", h.stdout);
    // with a final, the full list too
    run(s.lead().args(["post", "info"]), Some("notice")).ok();
    run(
        s.lead().args(["post", "final"]),
        Some(&decisions_body(1, true)),
    )
    .ok();
    let lines = banto_inbox_out(&s);
    assert!(has_full_list(&lines), "{lines:?}");
    assert!(!lines.contains(&short_line()), "{lines:?}");
}

// The 100 ms promise of the hook holds while it reads the config. Compared with a call without a config measured at the
// same time (a control), not with the wall clock, so a slow start under load does not fail it
#[test]
fn session_start_with_config_returns_within_100ms() {
    let s = Sandbox::new();
    s.write_config(&format!(
        "{}\n[ask]\nremove = [\"pr-create\"]\n",
        banto_cli::configview::template()
    ));
    let bare = Sandbox::new();
    let took = |s: &Sandbox| {
        let t = Instant::now();
        hook_context(&mut lead_hook(s), "startup");
        t.elapsed()
    };
    // the first run includes loading right after the build, so it is not measured
    took(&s);
    took(&bare);
    let (mut with, mut without) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        without.push(took(&bare));
        with.push(took(&s));
    }
    with.sort();
    without.sort();
    let extra = with[2].saturating_sub(without[2]);
    eprintln!("hook session-start took: with config {with:?}, without {without:?}");
    assert!(
        extra < Duration::from_millis(100),
        "the config added {extra:?}; with config {with:?}, without {without:?}"
    );
}

// [limits] min_free_mb is the limit for writing the ledger (environment > config > default)
#[test]
fn min_free_mb_from_config_guards_ledger_writes() {
    let s = Sandbox::seeded();
    s.write_config("[limits]\nmin_free_mb = 100000000\n");
    let infos = || -> i64 {
        s.db()
            .query_row("SELECT count(*) FROM messages WHERE kind='info'", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let o = run(s.lead().args(["post", "info"]), Some("notice"));
    o.fails(11);
    assert_eq!(infos(), 0, "nothing posted");
    // the environment variable comes first
    run(
        s.lead()
            .env(names::env_var("MIN_FREE_MB"), "1")
            .args(["post", "info"]),
        Some("notice"),
    )
    .ok();
    assert_eq!(infos(), 1);
    // doctor shows the limit it read from the config
    let d = doctor(&s, &[]);
    assert!(d.stdout.contains("100000000"), "{}", d.stdout);
}

/// A broken ledger or a relative root does not drop the list from SessionStart (a warning line is added)
#[test]
fn session_start_list_survives_broken_ledger_and_relative_root() {
    let s = Sandbox::new();
    s.write_config("[ask]\nremove = [\"pr-create\"]\n");
    std::fs::create_dir_all(s.root()).unwrap();
    std::fs::write(s.root().join(names::DB_FILE), "this is not a ledger").unwrap();
    let mut broken = lead_hook(&s);
    broken.env(names::env_var("BIND"), BIND);
    let mut rel = lead_hook(&s);
    rel.env(names::env_var("BIND"), BIND)
        .env(names::env_var("ROOT"), "rel/root");
    for (what, mut c) in [("broken ledger", broken), ("relative root", rel)] {
        let ctx = hook_context(&mut c, "compact");
        assert!(
            ctx.contains("cannot write to the bnt ledger"),
            "{what}: {ctx}"
        );
        assert!(ctx.contains("- main-merge: "), "{what}: {ctx}");
        assert!(
            ctx.contains("Not asked (removed in the config)"),
            "{what}: {ctx}"
        );
    }
}

/// A leftover `[autopilot]` table (the retired role) only warns in doctor, not NG (exit 0)
#[test]
fn retired_autopilot_table_is_a_warning_not_ng() {
    let s = Sandbox::new();
    s.write_config("schema = 1\n[autopilot]\nenabled = true\n");
    let o = doctor(&s, &[]);
    o.ok();
    assert!(!o.stdout.contains("NG"), "{}", o.stdout);
}

/// The shipped template `share/config.example.toml`: copied as it is, and with every `# key = value` and `# [table]`
/// line uncommented, doctor gives no config NG or warning (every key in it is one bnt reads). An unknown key is an NG
#[test]
fn config_example_has_only_known_keys() {
    let s = Sandbox::new();
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/share/config.example.toml"
    ))
    .unwrap();
    let uncommented: String = text
        .lines()
        .map(|l| match l.strip_prefix("# ") {
            Some(rest)
                if rest.starts_with('[')
                    || rest.split_once(" = ").is_some_and(|(k, _)| {
                        !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                    }) =>
            {
                rest
            }
            _ => l,
        })
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(uncommented.contains("\n[[guard]]\n"), "{uncommented}");
    let name = "config.example.toml";
    let path = s.dir.join(name);
    let var = names::env_var("CONFIG");
    for (body, all) in [(&text, true), (&uncommented, false)] {
        std::fs::write(&path, body).unwrap();
        let o = doctor(&s, &[(&var, path.to_str().unwrap())]);
        let bad: Vec<&str> = o
            .stdout
            .lines()
            .filter(|l| l.starts_with("Warning") || (l.starts_with("NG: ") && l.contains(name)))
            .collect();
        assert!(bad.is_empty(), "{bad:?}\n{body}");
        // copied as it is, it asks everything (the defaults)
        if all {
            assert_eq!(asks(&o), ALL);
        }
    }
    let added = uncommented.replacen("\n[limits]\n", "\n[limits]\nno_such_key = 1\n", 1);
    assert_ne!(added, uncommented);
    std::fs::write(&path, added).unwrap();
    let o = doctor(&s, &[(&var, path.to_str().unwrap())]);
    o.fails(5);
    assert!(
        o.stdout
            .lines()
            .any(|l| l.starts_with(&format!("NG: {name}:")) && l.contains("no_such_key")),
        "{}",
        o.stdout
    );
}

/// The `help config --json` of the sandbox (exit 0)
fn config_json(s: &Sandbox, extra: &[(&str, &str)]) -> Out {
    let mut c = s.cmd();
    for (k, v) in extra {
        c.env(k, v);
    }
    run(c.args(["help", "config", "--json"]), None)
}

/// Without `[agent] kind` and `BANTO_AGENT_KIND`, the agent is claude
#[test]
fn agent_kind_defaults_to_claude() {
    let s = Sandbox::new();
    let o = config_json(&s, &[]);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).expect(&o.stdout);
    assert_eq!(v["agent_kind"], "claude");
}

/// An unknown agent kind: exit 2 from the environment; from the config file an NG of doctor with its line, and the
/// default is used
#[test]
fn unknown_agent_kind_is_exit_2_from_env_and_ng_from_config() {
    let s = Sandbox::new();
    let var = names::env_var(names::AGENT_KIND);
    config_json(&s, &[(var.as_str(), "other")]).fails(2);
    s.write_config("[agent]\nkind = \"other\"\n");
    let o = doctor(&s, &[]);
    o.fails(5);
    let want = format!("NG: {}:2: ", names::CONFIG_FILE);
    assert!(
        o.stdout.lines().any(|l| l.starts_with(&want)),
        "{want}\n{}",
        o.stdout
    );
    let o = config_json(&s, &[]);
    o.ok();
    let v: Value = serde_json::from_str(o.stdout.trim()).expect(&o.stdout);
    assert_eq!(v["agent_kind"], "claude");
}

/// While the user is asked about everything, each list shows every item as asked although the config removes some: the
/// start of a session, the banto's inbox, help ask-rules and doctor
#[test]
fn go_off_puts_the_removed_items_back_on_every_list() {
    let s = Sandbox::seeded();
    s.write_config("schema = 1\n[ask]\nremove = [\"main-merge\", \"other-decisions\"]\n");
    let texts = || {
        s.insert_message("question", "lead", "banto", "a question");
        let start = serde_json::json!({"session_id": SID, "hook_event_name": "SessionStart", "source": "startup"});
        [
            run(
                s.lead().args(["hook", "session-start"]),
                Some(&start.to_string()),
            ),
            run(s.banto().arg("inbox"), None),
            run(s.lead().args(["help", names::HELP_ASK_RULES]), None),
            run(s.lead().args(["doctor"]), None),
        ]
        .map(|o| o.stdout)
    };
    for t in texts() {
        assert!(!t.contains("Not asked: none"), "{t}");
    }
    run(s.banto().args(["go", "off"]), None).ok();
    for t in texts() {
        assert!(t.contains("Not asked: none"), "{t}");
    }
}
