//! Parsing of a brief (`jobs/<job>/briefs/<task>.md`; the lead writes it as the input of a worker).
//!
//! `GOAL:`, `SCOPE:`, `ACCEPTANCE:`, `VERIFY:`, `NONZERO:` (optional), `SETUP:`, `FORBIDDEN:`, `NOTES:`, `REVIEW:`,
//! `MODEL:` and `WAVE:` (optional) at the start of a line begin a section. The lines up to the next heading (`- …`
//! items and so on) continue it; a line with an unknown word also continues it.
//! VERIFY, NONZERO, SETUP, REVIEW, MODEL and WAVE take one line (a continuation line is a format violation). An agent
//! never copies the brief by hand: `bnt worker` copies it to tasks.
//! The first line of SCOPE and FORBIDDEN, `Paths: <glob>, …`, is read by [`path_rule`] (the out-of-scope check of
//! `bnt verify`).

use crate::names;

/// The heading words, in the order they are written.
pub const KEYS: &[&str] = &[
    "GOAL",
    "SCOPE",
    "ACCEPTANCE",
    "VERIFY",
    "NONZERO",
    "SETUP",
    "FORBIDDEN",
    "NOTES",
    "REVIEW",
    "MODEL",
    "WAVE",
];

/// The headings whose absence is a format violation.
pub const REQUIRED: &[&str] = &["GOAL", "SCOPE", "ACCEPTANCE", "VERIFY", "REVIEW"];

/// The headings written on one line.
const ONE_LINE: &[&str] = &["VERIFY", "NONZERO", "SETUP", "REVIEW", "MODEL", "WAVE"];

/// How to fix the format (the fix of exit 5).
pub fn format_fix() -> String {
    format!(
        "write each heading once at the start of a line: GOAL:, SCOPE: (first line {PATHS_LABEL}: <glob>, …), ACCEPTANCE:, VERIFY: (one line), NONZERO: failure|artifact (optional), SETUP: (one line; none if nothing), FORBIDDEN: (first line {PATHS_LABEL}: <glob>, …), NOTES:, REVIEW: yes|no, MODEL: (optional), WAVE: an integer 1 or more (optional; no WAVE: is wave 0) (template: ~/{}/{})",
        names::DOCS_DIR_REL,
        names::BRIEF_DOC
    )
}

/// What a nonzero exit of VERIFY means (`NONZERO:` of the brief; a failure when it is missing).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NonZero {
    /// Nonzero is a failure (the default).
    #[default]
    Fail,
    /// Nonzero is the artifact: the result of what VERIFY looked for (shown in the summary of `bnt verify`).
    Artifact,
}

impl NonZero {
    /// The word written in a brief.
    pub fn word(self) -> &'static str {
        match self {
            NonZero::Fail => "failure",
            NonZero::Artifact => "artifact",
        }
    }

    /// The Japanese word, still read because a lead may write the brief in Japanese.
    fn word_ja(self) -> &'static str {
        match self {
            NonZero::Fail => "失敗",
            NonZero::Artifact => "成果物",
        }
    }

    /// Reads [`NonZero::word`] (any case) or its Japanese word.
    pub fn from_word(w: &str) -> Option<NonZero> {
        [NonZero::Fail, NonZero::Artifact]
            .into_iter()
            .find(|n| w == n.word_ja() || w.eq_ignore_ascii_case(n.word()))
    }
}

/// The "nothing" word of SETUP: `none` (any case) or the Japanese `なし`.
fn is_no_setup(s: &str) -> bool {
    s == "なし" || s.eq_ignore_ascii_case("none")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    pub goal: String,
    pub scope: String,
    pub acceptance: String,
    pub verify: String,
    /// SETUP (None for none or empty).
    pub setup: Option<String>,
    pub forbidden: String,
    pub notes: String,
    pub review: bool,
    /// The first word of MODEL (None when missing).
    pub model: Option<String>,
    /// The wave number of WAVE (1 or more; None when missing).
    pub wave: Option<i64>,
    /// NONZERO (a failure when missing).
    pub nonzero: NonZero,
}

/// The form of a model name: lower-case letters, digits, `-` and `.`, up to 32 characters.
pub fn valid_model(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 32
        && m.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
}

/// For a heading line: (heading word, the value after it). The colon may be half-width or full-width.
pub fn head_of(line: &str) -> Option<(&'static str, &str)> {
    for k in KEYS {
        if let Some(rest) = line.strip_prefix(k)
            && let Some(v) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：'))
        {
            return Some((k, v.trim()));
        }
    }
    None
}

/// Parses a brief. A format violation returns every reason.
pub fn parse(text: &str) -> Result<Brief, Vec<String>> {
    let mut found: Vec<(&'static str, String, usize)> = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some((k, v)) = head_of(line) {
            if found.iter().any(|(fk, _, _)| *fk == k) {
                errs.push(format!("{k}: appears twice (line {})", i + 1));
                continue;
            }
            found.push((k, v.to_string(), 0));
        } else if let Some((k, body, extra)) = found.last_mut() {
            if line.trim().is_empty() {
                continue;
            }
            if ONE_LINE.contains(k) {
                *extra += 1;
                continue;
            }
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(line.trim_end());
        }
    }
    for (k, _, extra) in &found {
        if *extra > 0 {
            errs.push(format!("{k}: one line only ({extra} more lines follow)"));
        }
    }
    let get = |k: &str| {
        found
            .iter()
            .find(|(fk, _, _)| *fk == k)
            .map(|(_, v, _)| v.trim().to_string())
    };
    for k in REQUIRED {
        match get(k) {
            None => errs.push(format!("{k}: missing")),
            Some(v) if v.is_empty() => errs.push(format!("{k}: empty")),
            _ => {}
        }
    }
    let review = match get("REVIEW").as_deref().map(first_word) {
        Some("yes") => true,
        Some("no") | None => false,
        Some(o) => {
            errs.push(format!("REVIEW: takes yes or no ({o})"));
            false
        }
    };
    let model = match get("MODEL") {
        None => None,
        Some(v) if v.is_empty() => None,
        Some(v) => {
            let w = first_word(&v).to_string();
            if !valid_model(&w) {
                errs.push(format!(
                    "MODEL: wrong form ({w}; lower-case letters, digits, - and ., up to 32 characters)"
                ));
            }
            Some(w)
        }
    };
    let wave = match get("WAVE") {
        None => None,
        Some(v) => match first_word(&v).parse::<i64>() {
            Ok(n) if n >= 1 => Some(n),
            _ => {
                errs.push(format!(
                    "WAVE: takes an integer 1 or more ({v}); no WAVE: is wave 0"
                ));
                None
            }
        },
    };
    let nonzero = match get("NONZERO").as_deref().map(first_word) {
        None | Some("") => NonZero::Fail,
        Some(w) => NonZero::from_word(w).unwrap_or_else(|| {
            errs.push(format!("NONZERO: takes failure or artifact ({w})"));
            NonZero::Fail
        }),
    };
    if !errs.is_empty() {
        return Err(errs);
    }
    let setup = get("SETUP").filter(|s| !s.is_empty() && !is_no_setup(s));
    Ok(Brief {
        goal: get("GOAL").unwrap_or_default(),
        scope: get("SCOPE").unwrap_or_default(),
        acceptance: get("ACCEPTANCE").unwrap_or_default(),
        verify: get("VERIFY").unwrap_or_default(),
        setup,
        forbidden: get("FORBIDDEN").unwrap_or_default(),
        notes: get("NOTES").unwrap_or_default(),
        review,
        model,
        wave,
        nonzero,
    })
}

/// The mark of the first line of SCOPE and FORBIDDEN (`Paths: a/**, b/c.rs`; read in any case). `bnt` writes this
/// form when it builds a brief.
pub const PATHS_LABEL: &str = "Paths";
/// The Japanese form of [`PATHS_LABEL`] (`パス: a/**`), still read because a lead may write the brief in Japanese.
pub const PATHS_LABEL_JA: &str = "パス";

/// The rest of the line after a leading `Paths` (any case) or `パス` (None when it has neither).
fn strip_paths_label(l: &str) -> Option<&str> {
    l.strip_prefix(PATHS_LABEL_JA).or_else(|| {
        let n = PATHS_LABEL.len();
        (l.len() >= n && l.is_char_boundary(n) && l[..n].eq_ignore_ascii_case(PATHS_LABEL))
            .then(|| &l[n..])
    })
}

/// A SCOPE or FORBIDDEN section split into the globs that can be checked and the words that cannot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathRule {
    /// The globs after `Paths:` on the first line (relative to the repository root; in the order written).
    pub globs: Vec<String>,
    /// The words that cannot be checked: words on the `Paths:` line that do not look like paths, and each later line.
    /// Without `Paths:`, every line.
    pub unmatched: Vec<String>,
}

impl PathRule {
    /// Whether the path matches one of the globs.
    pub fn matches(&self, path: &str) -> bool {
        self.globs.iter().any(|g| glob_match(g, path))
    }
}

impl Brief {
    pub fn scope_paths(&self) -> PathRule {
        path_rule(&self.scope)
    }
    pub fn forbidden_paths(&self) -> PathRule {
        path_rule(&self.forbidden)
    }
}

/// Reads the body of a section (after the heading word). When the first line starts with `Paths:` (a full-width colon
/// too), the rest is cut at `,`, `，` and `、` into globs; words that do not look like paths ([`looks_like_path`]) go to
/// the unmatched words. Each later line is one unmatched word. Without `Paths:` (an old brief), every line is unmatched
/// (it is not refused).
pub fn path_rule(section: &str) -> PathRule {
    let mut lines = section.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut r = PathRule::default();
    let first = lines.next();
    let rest = first.and_then(|l| {
        strip_paths_label(l).and_then(|v| {
            v.trim_start()
                .strip_prefix(':')
                .or_else(|| v.trim_start().strip_prefix('：'))
        })
    });
    match rest {
        Some(v) => {
            for w in v.split([',', '，', '、']).map(str::trim) {
                if w.is_empty() {
                    continue;
                }
                if looks_like_path(w) {
                    r.globs.push(w.to_string());
                } else {
                    r.unmatched.push(w.to_string());
                }
            }
        }
        None => r.unmatched.extend(first.map(str::to_string)),
    }
    r.unmatched.extend(lines.map(str::to_string));
    r
}

/// Whether a word looks like a path (glob) relative to the repository root: not empty, only printable ASCII (no space,
/// no non-ASCII), not starting with `/` or `~`, and no `..` part.
pub fn looks_like_path(w: &str) -> bool {
    !w.is_empty()
        && w.chars().all(|c| c.is_ascii_graphic())
        && !w.starts_with('/')
        && !w.starts_with('~')
        && !w.split('/').any(|seg| seg == "..")
}

/// A small glob match (no dependency). `**` is zero or more characters including `/` (`a/**/b` also matches `a/b`),
/// `*` zero or more characters without `/`, `?` one character that is not `/`, anything else itself. A glob ending in
/// `/` (`src/`) is the same as `src/**`. A glob without `*` or `?` matches that path or anything under it (`docs`
/// matches `docs/a.md`).
fn glob_match(pat: &str, path: &str) -> bool {
    let pat = pat.strip_prefix("./").unwrap_or(pat);
    if let Some(dir) = pat.strip_suffix('/') {
        return glob_match(&format!("{dir}/**"), path);
    }
    if !pat.contains(['*', '?']) {
        return path == pat
            || path
                .strip_prefix(pat)
                .is_some_and(|rest| rest.starts_with('/'));
    }
    let p: Vec<char> = pat.chars().collect();
    let s: Vec<char> = path.chars().collect();
    glob_at(&p, &s)
}

fn glob_at(p: &[char], s: &[char]) -> bool {
    match p {
        [] => s.is_empty(),
        ['*', '*', rest @ ..] => {
            // `**/` skips zero or more separators, so `a/**/b` matches `a/b`.
            if let ['/', after @ ..] = rest
                && glob_at(after, s)
            {
                return true;
            }
            (0..=s.len()).any(|i| glob_at(rest, &s[i..]))
        }
        ['*', rest @ ..] => {
            for i in 0..=s.len() {
                if glob_at(rest, &s[i..]) {
                    return true;
                }
                if i < s.len() && s[i] == '/' {
                    break;
                }
            }
            false
        }
        ['?', rest @ ..] => !s.is_empty() && s[0] != '/' && glob_at(rest, &s[1..]),
        [c, rest @ ..] => !s.is_empty() && s[0] == *c && glob_at(rest, &s[1..]),
    }
}

/// The first word: up to a space or a parenthesis, half-width or full-width (`MODEL: opus (deep)` → `opus`).
fn first_word(s: &str) -> &str {
    let end = s
        .find(|c: char| c.is_whitespace() || c == '（' || c == '(')
        .unwrap_or(s.len());
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "GOAL: build something\nSCOPE: src/\nACCEPTANCE:\n- it passes\n- it is fast\nVERIFY: mise run ci\nSETUP: none\nFORBIDDEN: ~/.claude\nNOTES:\n- reference\nREVIEW: yes\nMODEL: opus（deep）\n";

    #[test]
    fn parses_all_sections() {
        let b = parse(OK).unwrap();
        assert_eq!(b.goal, "build something");
        assert_eq!(b.acceptance, "- it passes\n- it is fast");
        assert_eq!(b.verify, "mise run ci");
        assert_eq!(b.setup, None);
        assert!(b.review);
        assert_eq!(b.model.as_deref(), Some("opus"));
        assert_eq!(b.notes, "- reference");
        assert_eq!(b.nonzero, NonZero::Fail);
    }

    #[test]
    fn violations_are_listed() {
        let e = parse("GOAL: x\nVERIFY: a\nb\nREVIEW: maybe\nMODEL: Opus\nGOAL: y\n").unwrap_err();
        let all = e.join("\n");
        for want in [
            "GOAL: appears twice",
            "VERIFY: one line only",
            "SCOPE: missing",
            "ACCEPTANCE: missing",
            "REVIEW: takes yes or no",
            "MODEL: wrong form",
        ] {
            assert!(all.contains(want), "{want} is missing: {all}");
        }
    }

    #[test]
    fn wave_after_review_is_parsed() {
        let t = format!("{OK}WAVE: 2\n");
        assert_eq!(parse(&t).unwrap().wave, Some(2));
        let t = "GOAL: x\nSCOPE: s\nACCEPTANCE: a\nVERIFY: v\nSETUP: none\nREVIEW: no\nWAVE: 3 (third wave)\n";
        assert_eq!(parse(t).unwrap().wave, Some(3));
        assert_eq!(parse(OK).unwrap().wave, None);
    }

    #[test]
    fn wave_violations() {
        for bad in [
            "WAVE: abc\n",
            "WAVE: 0\n",
            "WAVE: -1\n",
            "WAVE: 1\nmore\n",
            "WAVE:\n",
        ] {
            let e = parse(&format!("{OK}{bad}")).unwrap_err().join("\n");
            assert!(e.contains("WAVE:"), "{bad:?}: {e}");
        }
    }

    #[test]
    fn setup_and_model_optional() {
        let b =
            parse("GOAL: x\nSCOPE: s\nACCEPTANCE: a\nVERIFY: v\nSETUP: mise install\nREVIEW: no\n")
                .unwrap();
        assert_eq!(b.setup.as_deref(), Some("mise install"));
        assert_eq!(b.model, None);
        assert!(!b.review);
    }

    #[test]
    fn japanese_words_are_still_read() {
        let t = "GOAL：x\nSCOPE: パス: src/**\nACCEPTANCE: a\nVERIFY: v\nNONZERO: 成果物\nSETUP: なし\nREVIEW: no\n";
        let b = parse(t).unwrap();
        assert_eq!(b.goal, "x");
        assert_eq!(b.setup, None);
        assert_eq!(b.nonzero, NonZero::Artifact);
        assert_eq!(b.scope_paths().globs, ["src/**"]);
    }

    #[test]
    fn path_rule_reads_first_line_globs_and_keeps_the_rest_as_unmatched() {
        let r = path_rule("Paths: src/**, tests/*.rs，docs/、 README.md\n- a text line\nmore text");
        assert_eq!(r.globs, ["src/**", "tests/*.rs", "docs/", "README.md"]);
        assert_eq!(r.unmatched, ["- a text line", "more text"]);
        // Full-width colon, spaces around the colon, any case.
        let r = path_rule("paths ： a/**,b");
        assert_eq!(r.globs, ["a/**", "b"]);
        assert!(r.unmatched.is_empty());
        // Words that do not look like paths (non-ASCII, spaces, absolute, ~, ..) are unmatched.
        let r = path_rule("Paths: src/**, 日本語の語, ~/.local/share/banto, /etc/x, ../up, a b");
        assert_eq!(r.globs, ["src/**"]);
        assert_eq!(
            r.unmatched,
            [
                "日本語の語",
                "~/.local/share/banto",
                "/etc/x",
                "../up",
                "a b"
            ]
        );
    }

    #[test]
    fn path_rule_without_label_is_all_unmatched() {
        let r = path_rule("src/**, tests/**\n- second line");
        assert!(r.globs.is_empty());
        assert_eq!(r.unmatched, ["src/**, tests/**", "- second line"]);
        assert_eq!(path_rule(""), PathRule::default());
        // Paths: on the second line is not the mark.
        let r = path_rule("text\nPaths: src/**");
        assert!(r.globs.is_empty());
        assert_eq!(r.unmatched.len(), 2);
        let b = parse(OK).unwrap();
        assert!(b.scope_paths().globs.is_empty());
        assert_eq!(b.forbidden_paths().unmatched, ["~/.claude"]);
    }

    #[test]
    fn paths_match_double_star_star_question_and_plain_globs() {
        let yes = [
            ("src/**", "src/a.rs"),
            ("src/**", "src/x/y/z.rs"),
            ("src/", "src/x/y.rs"),
            ("./src/**", "src/a.rs"),
            ("**/*.md", "a.md"),
            ("**/*.md", "docs/x/a.md"),
            ("a/**/b.rs", "a/b.rs"),
            ("a/**/b.rs", "a/x/y/b.rs"),
            ("tests/*.rs", "tests/worker.rs"),
            ("src/?.rs", "src/a.rs"),
            ("share/docs/brief.md", "share/docs/brief.md"),
            ("docs", "docs/a.md"),
            (".github/**", ".github/workflows/ci.yml"),
            ("*", "README.md"),
        ];
        for (p, s) in yes {
            let r = path_rule(&format!("Paths: {p}"));
            assert!(r.matches(s), "{p} matches {s}");
        }
        let no = [
            ("src/**", "srcx/a.rs"),
            ("src/**", "tests/a.rs"),
            ("tests/*.rs", "tests/common/mod.rs"),
            ("src/?.rs", "src/ab.rs"),
            ("src/?.rs", "src//.rs"),
            ("share/docs/brief.md", "share/docs/brief.md.bak"),
            ("docs", "docsx/a.md"),
            ("*", "src/a.rs"),
            ("a/**/b.rs", "a/xb.rs"),
        ];
        for (p, s) in no {
            let r = path_rule(&format!("Paths: {p}"));
            assert!(!r.matches(s), "{p} does not match {s}");
        }
        let r = path_rule("Paths: src/**, Cargo.toml");
        assert!(r.matches("src/brief.rs") && r.matches("Cargo.toml"));
        assert!(!r.matches("Cargo.lock"));
    }
}
