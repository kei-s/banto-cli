//! The checks of `bnt worker` when it reads a brief (warnings only; they change neither the exit code nor whether the
//! worker starts), and, for a machine job outside git, the copy of what SCOPE covers to `backup/<task>/` before the
//! worker starts.
//!
//! Each warning of [`warnings`] is one line that names the section and the word, and says how to fix it:
//! - a terminal ID (the shape of real hc IDs, `t1bd`, `t16w`: `t`, one digit, then 2 or 3 lower-case letters or digits)
//! - a line number `<path>:<number>` (right after a word with `/` or an extension; not URLs, `host:port/…` or times)
//! - `| grep -q` without `pipefail` in SETUP (a VERIFY pipe without pipefail is refused: [`verify_pipe_refusal`])
//! - the project record pitfalls.md is newer than the brief, and NOTES has no `pitfalls` word

use std::fs;
use std::path::{Path, PathBuf};

use crate::brief::{self, PathRule};
use crate::error::Res;

/// The head of a warning line (tests and readers look for it).
pub const WARN_HEAD: &str = "Warning: brief";

/// How many names a list shows (the rest only as a count).
pub const LIST_MAX: usize = 5;

/// The events op of the copy outside git.
pub const OP_NOGIT_BACKUP: &str = "nogit-backup";

/// The first `n` items joined with `, `, and the rest as "(and N more)".
pub fn few(items: &[String], n: usize) -> String {
    let mut s = items
        .iter()
        .take(n)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > n {
        s.push_str(&format!(" (and {} more)", items.len() - n));
    }
    s
}

/// The lines of a brief with their sections (for a heading line, only what follows the heading).
fn lines_by_section(text: &str) -> Vec<(&'static str, &str)> {
    let mut out = Vec::new();
    let mut cur: Option<&'static str> = None;
    for line in text.lines() {
        if let Some((k, v)) = brief::head_of(line) {
            cur = Some(k);
            out.push((k, v));
        } else if let Some(k) = cur {
            out.push((k, line));
        }
    }
    out
}

/// Characters that make up a word.
fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/')
}

/// The shape of a real hc terminal ID (`t1bd`, `t16w`, `t173`). Short ones such as `t1` and `t9`, common task names,
/// do not match.
fn is_term_id(w: &str) -> bool {
    let b = w.as_bytes();
    (4..=5).contains(&b.len())
        && b[0] == b't'
        && b[1].is_ascii_digit()
        && b[2..]
            .iter()
            .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

/// The terminal ID words of a line.
fn term_ids(line: &str) -> Vec<String> {
    line.split(|c: char| !word_char(c))
        .filter(|w| is_term_id(w))
        .map(str::to_string)
        .collect()
}

/// Characters of a path word: ASCII that is not a space, bracket, quote or separator.
fn path_char(c: char) -> bool {
    c.is_ascii_graphic()
        && !matches!(
            c,
            '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | '{' | '}' | ',' | ';' | '|'
        )
}

/// Whether it has `/`, or ends in `<name>.<1 to 6 characters starting with a letter>` (an extension).
fn pathish(pre: &str) -> bool {
    if pre.contains('/') {
        return true;
    }
    match pre.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty()
                && (1..=6).contains(&ext.len())
                && ext.starts_with(|c: char| c.is_ascii_alphabetic())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
        }
        None => false,
    }
}

/// The `<path>:<number>` words of a line (not URL words or `host:port/…`).
fn line_refs(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in line.split(|c: char| !path_char(c)) {
        if w.contains("://") {
            continue;
        }
        let b = w.as_bytes();
        for (i, _) in w.match_indices(':') {
            let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if digits == 0 {
                continue;
            }
            let end = i + 1 + digits;
            if b.get(end) == Some(&b'/') {
                continue;
            }
            if pathish(&w[..i]) {
                out.push(w[..end].to_string());
                break;
            }
        }
    }
    out
}

/// Whether there is `| grep -q` (also `-qE`, `--quiet`, `--silent`). `||` does not count.
fn has_pipe_grep_q(line: &str) -> bool {
    let b = line.as_bytes();
    for (i, _) in line.match_indices('|') {
        if b.get(i + 1) == Some(&b'|') || (i > 0 && b[i - 1] == b'|') {
            continue;
        }
        let mut words = line[i + 1..].split_whitespace();
        if words.next() != Some("grep") {
            continue;
        }
        for w in words {
            if !w.starts_with('-') {
                break;
            }
            if w == "--quiet" || w == "--silent" || (!w.starts_with("--") && w.contains('q')) {
                return true;
            }
        }
    }
    false
}

/// Whether there is a pipe (`|`, `|&`; not `||`) outside quotes.
fn has_unquoted_pipe(line: &str) -> bool {
    let c: Vec<char> = line.chars().collect();
    let (mut i, mut q) = (0, None::<char>);
    while i < c.len() {
        match (q, c[i]) {
            (_, '\\') if q != Some('\'') => i += 1,
            (None, '\'' | '"') => q = Some(c[i]),
            (Some(x), y) if x == y => q = None,
            (None, '|') => {
                if c.get(i + 1) == Some(&'|') {
                    i += 1;
                } else {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Whether it turns on `pipefail` (`set -o pipefail`, `set -euo pipefail`, `bash -o pipefail -c`: the word after
/// `-…o` is pipefail).
fn sets_pipefail(line: &str) -> bool {
    let w: Vec<&str> = line.split_whitespace().collect();
    w.windows(2).any(|p| {
        let opt = p[0];
        opt.len() >= 2
            && opt.starts_with('-')
            && !opt.starts_with("--")
            && opt.ends_with('o')
            && opt[1..].chars().all(|c| c.is_ascii_alphabetic())
            && p[1].trim_end_matches([';', '&', ')']) == "pipefail"
    })
}

/// When VERIFY uses a pipe without pipefail, which hides failures (the exit code of the last command of the pipe
/// becomes the result), the reason to refuse and the fix (`set -o pipefail; <VERIFY>`).
pub fn verify_pipe_refusal(verify: &str) -> Option<(String, String)> {
    if !has_unquoted_pipe(verify) || sets_pipefail(verify) {
        return None;
    }
    Some((
        format!(
            "the brief VERIFY uses a pipe without pipefail ({verify}; the exit code is the last command's and hides failures of earlier commands)"
        ),
        format!(
            "change the brief VERIFY to \"set -o pipefail; {verify}\", then {} worker again",
            crate::names::BIN
        ),
    ))
}

/// The warnings of a brief (one line each, starting with [`WARN_HEAD`]). `pitfalls` is the project record pitfalls.md
/// (None without a project).
pub fn warnings(text: &str, brief_path: &Path, pitfalls: Option<&Path>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (sec, line) in lines_by_section(text) {
        for id in term_ids(line) {
            let key = format!("id {sec} {id}");
            if !seen.contains(&key) {
                seen.push(key);
                out.push(format!(
                    "{WARN_HEAD} {sec}: \"{id}\" looks like a terminal ID. Do not write terminal IDs; they change on relaunch (write the task name or role)"
                ));
            }
        }
        for r in line_refs(line) {
            let key = format!("ref {sec} {r}");
            if !seen.contains(&key) {
                seen.push(key);
                out.push(format!(
                    "{WARN_HEAD} {sec}: \"{r}\" is a path with a line number. Do not write line numbers; they shift with edits (write the path and a searchable word such as a function name or heading)"
                ));
            }
        }
        // A VERIFY pipe is refused by `bnt worker` ([`verify_pipe_refusal`]); SETUP only gets a warning.
        if sec == "SETUP" && has_pipe_grep_q(line) && !line.contains("pipefail") {
            out.push(format!(
                "{WARN_HEAD} {sec}: \"| grep -q\" without pipefail (the pipe's exit code is grep's and misses failures of earlier commands). Put set -o pipefail; first"
            ));
        }
    }
    if let Some(p) = pitfalls
        && newer(p, brief_path)
    {
        let notes = lines_by_section(text)
            .into_iter()
            .filter(|(s, _)| *s == "NOTES")
            .map(|(_, l)| l.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join("\n");
        // The Japanese word counts too: a lead may write NOTES in Japanese.
        if !notes.contains("pitfalls") && !notes.contains("落とし穴") {
            out.push(format!(
                "{WARN_HEAD} NOTES: no pitfalls word (the project record {} is newer than the brief). Copy the items that apply into NOTES as \"pitfalls: …\" (if none, \"pitfalls: none apply\")",
                p.display()
            ));
        }
    }
    out
}

/// Whether `a` was modified after `b` (false when either cannot be read).
fn newer(a: &Path, b: &Path) -> bool {
    let m = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    matches!((m(a), m(b)), (Some(x), Some(y)) if x > y)
}

// ---------------------------------------------------------------- the copy outside git

/// The result of a copy.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Backup {
    /// How many paths were copied (a symlink counts once, as a link).
    pub copied: usize,
    /// How many were already in the backup and were not overwritten.
    pub kept: usize,
    /// The paths not copied because they would go past the limit (relative to the repository).
    pub over: Vec<String>,
    /// The total bytes copied.
    pub bytes: u64,
}

/// The leading parts of a glob that have no glob characters (`src/**` → `["src"]`).
fn literal_prefix(glob: &str) -> Vec<&str> {
    let g = glob.strip_prefix("./").unwrap_or(glob);
    g.split('/')
        .take_while(|s| !s.contains(['*', '?']))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Whether a path under the folder `dir` (relative to the repository) can match a glob (to walk less).
fn may_contain(rule: &PathRule, dir: &str) -> bool {
    let d: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    rule.globs.iter().any(|g| {
        let lit = literal_prefix(g);
        d.iter().zip(lit.iter()).all(|(a, b)| a == b)
    })
}

/// Copies the files and symlinks under `repo` that match the globs of the first SCOPE line ([`PathRule::matches`]) to
/// `dest`, at the same relative paths. What is already in `dest` is not overwritten. Symlinks are not followed but placed
/// as links. A file that would take the total past `max` bytes is not copied.
pub fn backup_scope(repo: &Path, rule: &PathRule, dest: &Path, max: u64) -> Res<Backup> {
    let mut b = Backup::default();
    if rule.globs.is_empty() {
        return Ok(b);
    }
    let mut stack: Vec<(PathBuf, String)> = vec![(repo.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let mut ents: Vec<_> = fs::read_dir(&dir)?.filter_map(Result::ok).collect();
        ents.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for e in ents {
            let Some(name) = e.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let r = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let ft = fs::symlink_metadata(e.path())?.file_type();
            if ft.is_dir() {
                if may_contain(rule, &r) {
                    subdirs.push((e.path(), r));
                }
                continue;
            }
            if !(ft.is_file() || ft.is_symlink()) || !rule.matches(&r) {
                continue;
            }
            let to = dest.join(&r);
            if fs::symlink_metadata(&to).is_ok() {
                b.kept += 1;
                continue;
            }
            if ft.is_symlink() {
                let target = fs::read_link(e.path())?;
                if let Some(p) = to.parent() {
                    fs::create_dir_all(p)?;
                }
                std::os::unix::fs::symlink(target, &to)?;
                b.copied += 1;
                continue;
            }
            let size = e.metadata()?.len();
            if b.bytes + size > max {
                b.over.push(r);
                continue;
            }
            if let Some(p) = to.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(e.path(), &to)?;
            b.bytes += size;
            b.copied += 1;
        }
        // Walk in name order (a stack, so push in reverse).
        stack.extend(subdirs.into_iter().rev());
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    /// A throwaway folder under the system temp folder, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let p = std::env::temp_dir().join(format!(
                "bnt-briefcheck-{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&p).unwrap();
            Scratch(p)
        }

        fn write(&self, rel: &str, body: &str) -> PathBuf {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, body).unwrap();
            p
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn warn(text: &str) -> Vec<String> {
        warnings(text, Path::new("/nonexistent/brief.md"), None)
    }

    #[test]
    fn terminal_ids_warn_only_in_the_shape_of_real_hc_ids() {
        let w = warn("GOAL: talk to t1bd and t16w\nNOTES: t173\n");
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(w.iter().all(|l| l.starts_with(WARN_HEAD)));
        assert!(w[0].contains("GOAL") && w[0].contains("t1bd"));
        assert!(w[2].contains("NOTES") && w[2].contains("t173"));
        assert!(warn("GOAL: t1 t9 t12 test t1bd.md src/t1bd\n").is_empty());
    }

    #[test]
    fn line_numbers_warn_but_urls_ports_and_times_do_not() {
        let w = warn("NOTES: src/brief.rs:120 and Cargo.toml:3:5 and (a/b:7)\n");
        assert_eq!(w.len(), 3, "{w:?}");
        for r in ["src/brief.rs:120", "Cargo.toml:3", "a/b:7"] {
            assert!(
                w.iter().any(|l| l.contains(&format!("\"{r}\""))),
                "{r}: {w:?}"
            );
        }
        assert!(
            warn("NOTES: http://localhost:8080/x https://e.com:443/a.md https://e.com/a.md:12 localhost:80/x 13:12 127.0.0.1:80 crate::a v1.2:3\n")
                .is_empty()
        );
    }

    #[test]
    fn setup_grep_q_without_pipefail_warns() {
        for bad in ["a | grep -q x", "a|grep -Eq x", "a | grep -E --quiet x"] {
            assert_eq!(warn(&format!("SETUP: {bad}\n")).len(), 1, "{bad}");
        }
        for ok in [
            "grep -q x f || true",
            "a | grep x",
            "a | grep --count x",
            "set -o pipefail; a | grep -q x",
        ] {
            assert!(warn(&format!("SETUP: {ok}\n")).is_empty(), "{ok}");
        }
        // Only SETUP is checked here; VERIFY is refused elsewhere.
        assert!(warn("VERIFY: a | grep -q x\nNOTES: a | grep -q x\n").is_empty());
    }

    #[test]
    fn a_verify_pipe_without_pipefail_is_refused_with_a_fix() {
        for bad in ["a | tail", "a |& tee x", "echo \"x\" | grep x"] {
            let (_, fix) = verify_pipe_refusal(bad).expect(bad);
            assert!(fix.contains(&format!("set -o pipefail; {bad}")), "{fix}");
        }
        for ok in [
            "mise run ci",
            "a || b",
            "grep -E 'a|b' f",
            "grep \"a|b\" f",
            "echo a\\|b",
            "set -o pipefail; a | b",
            "set -euo pipefail && a | b",
            "bash -o pipefail -c 'a | b'",
        ] {
            assert!(verify_pipe_refusal(ok).is_none(), "{ok}");
        }
        for still_bad in ["echo pipefail | b", "set +o pipefail; a | b"] {
            assert!(verify_pipe_refusal(still_bad).is_some(), "{still_bad}");
        }
    }

    #[test]
    fn a_newer_pitfalls_record_asks_for_the_pitfalls_word_in_notes() {
        let s = Scratch::new("pitfalls");
        let brief = s.write("brief.md", "");
        let pit = s.write("pitfalls.md", "- x");
        let old = SystemTime::now() - Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(&brief)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let without = "GOAL: x\nNOTES: nothing\n";
        assert_eq!(warnings(without, &brief, Some(&pit)).len(), 1);
        assert!(warnings("GOAL: x\nNOTES: Pitfalls: none apply\n", &brief, Some(&pit)).is_empty());
        assert!(warnings(without, &brief, None).is_empty());
        // The brief is newer than the record: no warning.
        assert!(warnings(without, &pit, Some(&brief)).is_empty());
    }

    #[test]
    fn few_counts_the_rest() {
        let v: Vec<String> = (0..7).map(|i| format!("p{i}")).collect();
        assert_eq!(few(&v, 5), "p0, p1, p2, p3, p4 (and 2 more)");
        assert_eq!(few(&v[..2], 5), "p0, p1");
    }

    #[test]
    fn backup_copies_what_scope_covers_without_overwriting_and_within_the_limit() {
        let s = Scratch::new("backup");
        let repo = s.0.join("repo");
        s.write("repo/src/a.rs", "aaaa");
        s.write("repo/src/x/b.rs", "bb");
        s.write("repo/top.toml", "t");
        s.write("repo/target/big.toml", "not under a glob root");
        s.write("repo/docs/a.md", "doc");
        std::os::unix::fs::symlink("a.rs", repo.join("src/link.rs")).unwrap();
        let dest = s.0.join("backup");
        s.write("backup/src/a.rs", "kept");
        let rule = brief::path_rule("Paths: src/**, *.toml");
        let got = backup_scope(&repo, &rule, &dest, 1024).unwrap();
        assert_eq!((got.copied, got.kept, got.bytes), (3, 1, 3));
        assert!(got.over.is_empty());
        assert_eq!(fs::read_to_string(dest.join("src/a.rs")).unwrap(), "kept");
        assert_eq!(fs::read_to_string(dest.join("src/x/b.rs")).unwrap(), "bb");
        assert_eq!(
            fs::read_link(dest.join("src/link.rs")).unwrap(),
            Path::new("a.rs")
        );
        assert!(dest.join("top.toml").is_file());
        assert!(!dest.join("target").exists());
        assert!(!dest.join("docs").exists());

        // Past the limit: not copied, listed in over.
        let dest2 = s.0.join("backup2");
        let got = backup_scope(&repo, &brief::path_rule("Paths: src/**"), &dest2, 5).unwrap();
        assert_eq!(got.over, ["src/x/b.rs"]);
        assert!(!dest2.join("src/x/b.rs").exists());
        // No globs: nothing is copied.
        let got = backup_scope(&repo, &brief::path_rule("src/**"), &dest2, 1024).unwrap();
        assert_eq!(got, Backup::default());
    }
}
