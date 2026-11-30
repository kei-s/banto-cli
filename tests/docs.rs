//! The docs still match the code: every code name, repository path and `bnt` command that `README.md`, `AGENTS.md`,
//! `CONTRIBUTING.md`, the `*.md` under `docs/` (subfolders too) and the shipped guides `share/docs/*.md` write in
//! backticks or code blocks exists. Decision records (`docs/decisions/`) are not read; they keep the names of their time.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use common::*;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// (path relative to the repository, text) of each doc that is read.
fn docs() -> Vec<(String, String)> {
    let mut files: Vec<PathBuf> = ["README.md", "AGENTS.md", "CONTRIBUTING.md"]
        .iter()
        .map(|f| root().join(f))
        .collect();
    let mut in_docs = Vec::new();
    for d in ["docs", "share/docs"] {
        markdown_under(&root().join(d), &mut in_docs);
    }
    in_docs.sort();
    files.extend(in_docs);
    files
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(root()).unwrap().display().to_string();
            (rel, std::fs::read_to_string(&p).unwrap())
        })
        .collect()
}

/// The `*.md` files under `dir` and its subfolders, except the decision records (`docs/decisions/`).
fn markdown_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            if p != root().join("docs/decisions") {
                markdown_under(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "md") {
            out.push(p);
        }
    }
}

/// The pieces of code in a doc: the backtick spans of prose lines and the lines of fenced code blocks.
fn code_spans(text: &str) -> Vec<(usize, Vec<String>)> {
    let mut out = Vec::new();
    let mut fenced = false;
    for (i, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        let spans: Vec<String> = if fenced {
            vec![line.to_string()]
        } else {
            line.split('`')
                .skip(1)
                .step_by(2)
                .map(str::to_string)
                .collect()
        };
        out.push((i + 1, spans));
    }
    out
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Whether `name` is defined in the module `m` (`src/<m>.rs` or `src/<m>/mod.rs`), or is a submodule of it.
fn defined(m: &str, name: &str) -> bool {
    // `common` and its modules are the shared code of the tests (tests/common/)
    let file = [
        format!("src/{m}.rs"),
        format!("src/{m}/mod.rs"),
        format!("tests/{m}/mod.rs"),
        format!("tests/common/{m}.rs"),
    ]
    .iter()
    .find_map(|f| std::fs::read_to_string(root().join(f)).ok());
    let Some(src) = file else {
        return false;
    };
    let sub = root().join(format!("src/{m}/{name}.rs")).is_file();
    sub || defined_in(&src, name)
}

fn defined_in(src: &str, name: &str) -> bool {
    let kinds = [
        "fn", "const", "enum", "struct", "static", "type", "trait", "mod",
    ];
    kinds.iter().any(|k| {
        [" ", "(", ":", "<", ";", " {"]
            .iter()
            .any(|end| src.contains(&format!("{k} {name}{end}")))
    }) || src.contains(&format!("macro_rules! {name} "))
}

/// The commands that `bnt help` lists with their subcommands, and whether `bnt help <topic>` passes.
struct Help {
    /// command -> the words that may follow it (empty: the command takes no subcommand word)
    commands: BTreeMap<String, BTreeSet<String>>,
    sandbox: Sandbox,
}

/// The usage parts of the "Commands:" section of `bnt help`: one string per usage, with its continuation lines (8
/// spaces of indent) joined; the description starts after two spaces.
fn usages(help: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let section = help
        .lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| l.is_empty() || l.starts_with(' '));
    for l in section {
        let usage = |rest: &str| rest.split("  ").next().unwrap_or("").to_string();
        if l.starts_with("  ") && l.as_bytes().get(2).is_some_and(u8::is_ascii_lowercase) {
            out.push(usage(&l[2..]));
        } else if l.starts_with("        ")
            && l.as_bytes().get(8).is_some_and(|b| *b != b' ')
            && let Some(last) = out.last_mut()
        {
            last.push(' ');
            last.push_str(&usage(&l[8..]));
        }
    }
    out
}

/// The alternatives of a usage after its command word: split on `|` outside brackets, and the first word of each.
fn sub_words(usage_rest: &str) -> Vec<String> {
    let mut alts = vec![String::new()];
    let mut depth = 0i32;
    for c in usage_rest.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            '|' if depth == 0 => {
                alts.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(a) = alts.last_mut() {
            a.push(c);
        }
    }
    alts.iter()
        .filter_map(|a| a.split_whitespace().next().map(str::to_string))
        .filter(|w| is_sub_word(w))
        .collect()
}

/// A word that names a command or a subcommand (not an option, a placeholder or a value).
fn is_sub_word(w: &str) -> bool {
    w.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

impl Help {
    fn new() -> Help {
        let sandbox = Sandbox::new();
        let out = run(sandbox.cmd().arg("help"), None);
        out.ok();
        let mut commands: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for u in usages(&out.stdout) {
            let (cmd, rest) = u.split_once(' ').unwrap_or((u.as_str(), ""));
            let subs = commands.entry(cmd.to_string()).or_default();
            // help's topics are checked by running them
            if cmd != "help" {
                subs.extend(sub_words(rest));
            }
        }
        assert!(
            commands.get("post").is_some_and(|s| s.contains("answer"))
                && commands.get("queue").is_some_and(|s| s.contains("unhold"))
                && commands.get("doctor").is_some_and(BTreeSet::is_empty),
            "{commands:?}"
        );
        Help { commands, sandbox }
    }

    fn topic_ok(&self, topic: &str) -> bool {
        run(self.sandbox.cmd().args(["help", topic]), None).code == 0
    }

    /// Why `bnt <words>` is not a command bnt help lists (None when it is).
    fn wrong(&self, words: &[&str]) -> Option<String> {
        let cmd = *words.first()?;
        let Some(subs) = self.commands.get(cmd) else {
            return Some(format!("bnt help lists no command {cmd}"));
        };
        let next = words.get(1).filter(|w| is_sub_word(w));
        if cmd == "help" {
            return next
                .filter(|t| !self.topic_ok(t))
                .map(|t| format!("bnt help {t} fails"));
        }
        match next {
            Some(sub) if !subs.is_empty() && !subs.contains(*sub) => {
                Some(format!("bnt help lists no {cmd} {sub}"))
            }
            _ => None,
        }
    }
}

/// The `bnt` commands in a piece of code: the span is cut at `;`, `&&`, `||`, `|`, `$(` and ` -- ` (also when an
/// operator sticks to a word, as in `2>&1;`), and each piece that starts with `bnt` (or a path ending in `/bnt`), after
/// a `$ ` prompt and environment assignments, gives the words after it.
fn bnt_commands(span: &str) -> Vec<Vec<&str>> {
    let mut pieces = vec![span];
    for op in ["&&", "||", ";", "|", "$(", " -- "] {
        pieces = pieces.iter().flat_map(|p| p.split(op)).collect();
    }
    pieces
        .iter()
        .filter_map(|p| {
            let p = p.trim();
            let p = p.strip_prefix("$ ").unwrap_or(p);
            let mut words = p.split_whitespace().skip_while(|w| w.contains('='));
            let first = words.next()?;
            (first == "bnt" || first.ends_with("/bnt")).then(|| words.collect())
        })
        .collect()
}

/// The problems of one doc (empty when every name, path and command exists).
fn problems(file: &str, text: &str, help: &Help) -> Vec<String> {
    let mut bad = Vec::new();
    for (line, spans) in code_spans(text) {
        for (i, sp) in spans.iter().enumerate() {
            let sp = sp.trim();
            // `module::item`
            if let Some((m, name)) = sp.split_once("::")
                && !m.is_empty()
                && m.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                && is_word(name)
                && !defined(m, name)
            {
                bad.push(format!("{file}:{line}: `{sp}`: no {name} in src/{m}.rs"));
            }
            // `src/<file>.rs` `item`
            if sp.starts_with("src/")
                && sp.ends_with(".rs")
                && let Some(next) = spans.get(i + 1)
                && is_word(next)
            {
                let src = std::fs::read_to_string(root().join(sp)).unwrap_or_default();
                if !defined_in(&src, next) {
                    bad.push(format!("{file}:{line}: no {next} in {sp}"));
                }
            }
            // a path of the repository
            if ["src/", "tests/", "scripts/", "docs/", "share/", "sdk-host/"]
                .iter()
                .any(|p| sp.starts_with(p))
                && !sp.contains([' ', '<', '*', '{'])
                && !root().join(sp).exists()
            {
                bad.push(format!("{file}:{line}: no such path: {sp}"));
            }
            // `bnt <command> [<subcommand>]`, also after a path (`~/.local/share/banto/bin/bnt doctor`)
            for words in bnt_commands(sp) {
                // a line that bnt prints starts with a label that ends in a colon (`bnt free slot: ...`)
                if words.iter().take(2).any(|x| x.ends_with(':')) {
                    continue;
                }
                if !words.first().is_some_and(|w| is_sub_word(w)) {
                    continue;
                }
                if let Some(why) = help.wrong(&words) {
                    bad.push(format!("{file}:{line}: `{sp}`: {why}"));
                }
            }
        }
    }
    bad
}

#[test]
fn docs_name_only_code_paths_and_commands_that_exist() {
    let help = Help::new();
    let docs = docs();
    assert!(
        docs.len() > 5,
        "{:?}",
        docs.iter().map(|d| &d.0).collect::<Vec<_>>()
    );
    let bad: Vec<String> = docs
        .iter()
        .flat_map(|(f, t)| problems(f, t, &help))
        .collect();
    assert!(
        bad.is_empty(),
        "docs that do not match the code:\n{}",
        bad.join("\n")
    );
}

/// The check itself: a doc that names a removed item, a missing path or a removed command fails, and the same doc
/// with names that exist passes.
#[test]
fn a_doc_that_names_what_is_gone_fails() {
    let help = Help::new();
    let good = "Read `names::BIN`, `ext::git` and `src/names.rs` `BRANCH_PREFIX`. See `tests/docs.rs`, run \
                `bnt doctor`, `bnt help install`, `x 2>&1; bnt post answer 3` and `bnt queue unhold 2`.\n```sh\n$ bnt status --brief\n```\n";
    assert_eq!(problems("good.md", good, &help), Vec::<String>::new());
    for gone in [
        "Read `names::NO_SUCH_NAME`.",
        "Read `src/names.rs` `NO_SUCH_NAME`.",
        "See `tests/no-such-test.rs`.",
        "Run `bnt gone <task>`.",
        "Run `bnt help nope`.",
        "```sh\n~/.local/share/banto/bin/bnt removed\n```",
        "Run `x 2>&1; bnt gone`.",
        "```sh\n$ bnt vanished\n```",
        "Run `bnt post gone`.",
        "Run `printf x | bnt hook gone`.",
    ] {
        assert!(!problems("x.md", gone, &help).is_empty(), "passed: {gone}");
    }
}

/// The docs in the subfolders of `docs/` are read (a doc moved into a folder is not dropped from the check), and the
/// decision records are not.
#[test]
fn docs_reads_the_subfolders_of_docs_but_not_the_decisions() {
    let names: Vec<String> = docs().into_iter().map(|d| d.0).collect();
    for f in [
        "docs/README.md",
        "docs/explanation/overview.md",
        "docs/contributing/testing.md",
    ] {
        assert!(names.iter().any(|n| n == f), "{f} not read: {names:?}");
    }
    assert!(
        !names.iter().any(|n| n.starts_with("docs/decisions/")),
        "{names:?}"
    );
}

// ---------------------------------------------------------------- relative links

/// The `*.md` files whose relative links are checked: every `*.md` that git tracks in the repository at `top`, in any
/// folder (decision records too), as absolute paths.
fn linked_docs(top: &Path) -> Vec<PathBuf> {
    let out = std::process::Command::new("git")
        .env_clear()
        .env("PATH", path_with_git())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(top)
        .args(["ls-files", "-z", "--", "*.md"])
        .output()
        .unwrap();
    assert!(out.status.success(), "git ls-files: {out:?}");
    let mut files: Vec<PathBuf> = String::from_utf8(out.stdout)
        .unwrap()
        .split('\0')
        .filter(|f| !f.is_empty())
        .map(|f| top.join(f))
        .collect();
    files.sort();
    files
}

/// The lines of prose (outside fenced code blocks) with their line numbers.
fn prose_lines(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut fenced = false;
    for (i, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced {
            out.push((i + 1, line));
        }
    }
    out
}

/// The anchor GitHub gives a heading: lower case, every character but letters, digits, `_`, `-` and spaces dropped,
/// and spaces turned into `-`.
fn heading_slug(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// The anchors of the headings of a doc. A heading that comes again gets `-1`, `-2`, … as on GitHub.
fn anchors(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for (_, line) in prose_lines(text) {
        let Some(h) = line.strip_prefix('#') else {
            continue;
        };
        let slug = heading_slug(h.trim_start_matches('#'));
        let n = seen.entry(slug.clone()).or_default();
        out.insert(if *n == 0 {
            slug.clone()
        } else {
            format!("{slug}-{n}")
        });
        *n += 1;
    }
    out
}

/// The targets of the Markdown links `[text](target)` of a prose line, outside code spans.
fn link_targets(line: &str) -> Vec<&str> {
    line.split('`')
        .step_by(2)
        .flat_map(|part| part.split("](").skip(1))
        .filter_map(|rest| {
            let end = rest.find([')', ' '])?;
            Some(&rest[..end])
        })
        .collect()
}

/// A path as it is shown: relative to the repository when it is inside it.
fn rel(p: &Path) -> String {
    p.strip_prefix(root()).unwrap_or(p).display().to_string()
}

/// The broken relative links of the doc `file` (an absolute path): a path that does not exist, or an anchor that is
/// not a heading of the target. Links with a scheme (`https:`, `mailto:`) are not read.
fn link_problems(file: &Path, text: &str) -> Vec<String> {
    let mut bad = Vec::new();
    let dir = file.parent().unwrap();
    for (n, line) in prose_lines(text) {
        for target in link_targets(line) {
            if target
                .split_once(':')
                .is_some_and(|(s, _)| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase()))
            {
                continue;
            }
            let (path, anchor) = target.split_once('#').unwrap_or((target, ""));
            // a link to a heading of the same doc reads `text`
            let (dest, dest_text) = if path.is_empty() {
                (file.to_path_buf(), Some(text.to_string()))
            } else {
                let p = dir.join(path);
                let t = std::fs::read_to_string(&p).ok();
                (p, t)
            };
            let why = if path.is_empty() && anchor.is_empty() || !path.is_empty() && !dest.exists()
            {
                Some(format!("no such file: {}", rel(&dest)))
            } else if !anchor.is_empty()
                && dest.extension().is_some_and(|x| x == "md")
                && !anchors(dest_text.as_deref().unwrap_or_default()).contains(anchor)
            {
                Some(format!("no heading #{anchor} in {}", rel(&dest)))
            } else {
                None
            };
            if let Some(why) = why {
                bad.push(format!("{}:{n}: ({target}): {why}", rel(file)));
            }
        }
    }
    bad
}

#[test]
fn relative_links_and_anchors_of_the_docs_exist() {
    let files = linked_docs(root());
    for f in ["README.md", "docs/README.md", "docs/decisions"] {
        assert!(
            files.iter().any(|p| p.starts_with(root().join(f))),
            "{f} not read: {files:?}"
        );
    }
    let bad: Vec<String> = files
        .iter()
        .flat_map(|f| link_problems(f, &std::fs::read_to_string(f).unwrap()))
        .collect();
    assert!(bad.is_empty(), "broken links:\n{}", bad.join("\n"));
}

/// The links of every tracked `*.md` are read, in any folder (not a list of folders); an untracked one is not
#[test]
fn every_tracked_markdown_file_is_read() {
    let sb = Sandbox::new();
    let top = sb.dir.join("repo");
    for f in ["README.md", "x/y/notes.md", "x/code.rs", "scratch.md"] {
        let p = top.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "[gone](gone.md)\n").unwrap();
    }
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git")
            .env_clear()
            .env("PATH", path_with_git())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("-C")
            .arg(&top)
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "README.md", "x"]);
    assert_eq!(
        linked_docs(&top),
        vec![top.join("README.md"), top.join("x/y/notes.md")]
    );
    let bad: Vec<String> = linked_docs(&top)
        .iter()
        .flat_map(|f| link_problems(f, &std::fs::read_to_string(f).unwrap()))
        .collect();
    assert_eq!(bad.len(), 2, "{bad:?}");
}

/// The check itself: a link to a missing file or heading fails; a link to a heading that is there (also one that
/// comes again), a folder, a URL or a link in code passes.
#[test]
fn a_broken_link_or_anchor_fails() {
    let sb = Sandbox::new();
    let d = sb.dir.join("links");
    std::fs::create_dir_all(d.join("sub")).unwrap();
    std::fs::write(
        d.join("sub/b.md"),
        "# B\n## Exit codes (2 or 15)\n## `bnt self install`\n## Same\n## Same\n",
    )
    .unwrap();
    let a = d.join("a.md");
    let good = "# Top\n[x](sub/b.md) [y](sub/b.md#exit-codes-2-or-15) [z](sub/b.md#bnt-self-install) \
                [s](sub/b.md#same-1) [t](#top) [d](sub/) [u](https://example.com/x#y) `[c](gone.md)`\n\
                ```\n[f](gone.md)\n```\n";
    assert_eq!(link_problems(&a, good), Vec::<String>::new());
    for broken in [
        "[x](sub/c.md)",
        "[x](sub/b.md#exit-codes)",
        "[x](#nowhere)",
        "[x](sub/b.md#same-2)",
        "[x](../links/sub/nope/)",
    ] {
        assert!(!link_problems(&a, broken).is_empty(), "passed: {broken}");
    }
}
