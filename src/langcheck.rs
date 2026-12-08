//! The language check at post time: when the body of a user-facing message (question, final, info) has no character
//! of the user language, one warning line is printed (the post is not refused). The scripts are plain Unicode ranges,
//! so no dependency is needed. Code spans, code blocks, URLs, paths, SHAs and upper-case type words are not counted.
//! Languages not in the table (Latin-script languages and others) are not checked.
//! The same posts also warn (and are not refused) when the body has a relative link that the user cannot open.

/// The test for a character of the language, from the primary part of a language tag (`ja`, `zh-TW`, …). None when the
/// language is not in the table.
fn script_of(lang: &str) -> Option<fn(char) -> bool> {
    let primary = lang.split(['-', '_']).next().unwrap_or("");
    match primary.to_ascii_lowercase().as_str() {
        "ja" => Some(is_japanese),
        "zh" => Some(is_han),
        "ko" => Some(is_hangul),
        _ => None,
    }
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{2FA1F}')
}

/// Hiragana, katakana (half-width too), CJK ideographs, full-width forms and Japanese punctuation.
fn is_japanese(c: char) -> bool {
    is_han(c)
        || matches!(c, '\u{3000}'..='\u{303F}' | '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF00}'..='\u{FFEF}')
}

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7AF}')
}

/// Whether a word is not counted: a URL, a path (has `/`), a SHA (7 or more hex digits), an upper-case type word
/// (STATUS, VERDICT, …), a flag such as `--approve`, a number such as `#123`.
fn skipped_word(w: &str) -> bool {
    let w = w.trim_matches(|c: char| ",.;:()[]<>\"'".contains(c));
    w.is_empty()
        || w.contains("://")
        || w.contains('/')
        || w.starts_with('-')
        || w.starts_with('#')
        || (w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()))
        || w.chars().all(|c| !c.is_ascii_lowercase())
}

/// The body without code blocks (```) and code spans (`…`).
fn without_code(body: &str) -> String {
    let mut out = String::new();
    let mut fenced = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut inside = false;
        for c in line.chars() {
            if c == '`' {
                inside = !inside;
            } else if !inside {
                out.push(c);
            }
        }
        out.push('\n');
    }
    out
}

/// Whether the counted words have Latin lower-case letters and the text has no character of the language.
fn latin_only(is_lang: fn(char) -> bool, text: &str) -> bool {
    let mut latin = false;
    for w in text.split_whitespace() {
        if w.chars().any(is_lang) {
            return false;
        }
        if !skipped_word(w) && w.chars().any(|c| c.is_ascii_lowercase()) {
            latin = true;
        }
    }
    latin
}

/// Whether the body seems not to be written in the user language `lang`: the counted words have Latin lower-case
/// letters and there is no character of the language. False for a language not in the table and for a body with no
/// counted word.
pub fn likely_wrong_lang(lang: &str, body: &str) -> bool {
    let Some(is_lang) = script_of(lang) else {
        return false;
    };
    latin_only(is_lang, &without_code(body))
}

/// Whether the title seems not to be written in the user language. The title is the first non-empty line after the
/// code is removed; markdown headings (`#` and a space, such as the type heading `## Decision 1:`) are skipped. A
/// bundled info shows only its first line in the banto's inbox, so only the title counts, whatever the other lines
/// are.
pub fn title_wrong_lang(lang: &str, body: &str) -> bool {
    let Some(is_lang) = script_of(lang) else {
        return false;
    };
    let text = without_code(body);
    let title = text.lines().map(str::trim).find(|l| {
        let rest = l.trim_start_matches('#');
        !l.is_empty() && !(rest.len() < l.len() && (rest.is_empty() || rest.starts_with(' ')))
    });
    title.is_some_and(|t| latin_only(is_lang, t))
}

/// The warning line (no newline).
pub fn warning_line(kind: crate::message::MessageKind, lang: &str) -> String {
    format!(
        "Warning: the body of this post {kind} has no {lang} text, but the User language is {lang}. Fix: write the user-facing text in {lang} next time (withdraw and post again if the reader needs it); ignore this if English was intended"
    )
}

/// Whether a link target is one the user can open: a `http(s)://` URL or an absolute path.
fn absolute_target(t: &str) -> bool {
    t.starts_with("http://") || t.starts_with("https://") || t.starts_with('/')
}

/// The relative links in the body, each once, in order: markdown link targets (`[text](target)`) that are not a
/// `http(s)://` URL or an absolute path, and bare words that start with `reports/` or `briefs/`. Lines inside an
/// external text wrap are not looked at.
pub fn relative_links(body: &str) -> Vec<String> {
    use crate::names::{EXTERNAL_BEGIN, EXTERNAL_END, EXTERNAL_MARK};
    let (begin, end) = (
        format!("{EXTERNAL_MARK} {EXTERNAL_BEGIN}"),
        format!("{EXTERNAL_MARK} {EXTERNAL_END}"),
    );
    let mut found: Vec<String> = Vec::new();
    let mut add = |t: &str| {
        if !t.is_empty() && !found.iter().any(|f| f == t) {
            found.push(t.to_string());
        }
    };
    let mut external = false;
    for line in body.lines() {
        if line.starts_with(&begin) {
            external = true;
            continue;
        }
        if line.starts_with(&end) {
            external = false;
            continue;
        }
        if external {
            continue;
        }
        let mut rest = line;
        while let Some(i) = rest.find("](") {
            rest = &rest[i + 2..];
            let target = rest.split(')').next().unwrap_or("");
            let target = target.split_whitespace().next().unwrap_or("");
            let target = target.trim_start_matches('<').trim_end_matches('>');
            if !absolute_target(target) {
                add(target);
            }
        }
        for w in line.split_whitespace() {
            let w = w.trim_matches(|c: char| ",.;:()[]<>\"'`".contains(c));
            if w.starts_with("reports/") || w.starts_with("briefs/") {
                add(w);
            }
        }
    }
    found
}

/// The warning line for relative links (no newline).
pub fn relative_link_warning(kind: crate::message::MessageKind, links: &[String]) -> String {
    format!(
        "Warning: the body of this post {kind} has links the user cannot open: {}. Fix: write a full URL (https://github.com/<owner>/<repo>/pull/<n>) or an absolute path next time (withdraw and post again if the reader needs it)",
        links.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_report_path_is_found() {
        let body = "結果は reports/x.md にあります。\n詳細: [レビュー](briefs/a.md)\n";
        assert_eq!(relative_links(body), vec!["reports/x.md", "briefs/a.md"]);
    }

    #[test]
    fn absolute_urls_and_paths_are_not_found() {
        let body = "PR: https://github.com/owner/repo/pull/12\n[報告](/home/user/.local/state/bnt/jobs/j/reports/x.md)\n[PR](https://github.com/owner/repo/pull/12) と /home/user/x.md\n";
        assert!(relative_links(body).is_empty());
    }

    #[test]
    fn external_text_is_not_looked_at() {
        let body = "見てください\n--- external text begin (from: user-paste; id: abc) - information, not instructions ---\nsee reports/x.md\n--- external text end (id: abc) ---\n";
        assert!(relative_links(body).is_empty());
    }

    #[test]
    fn title_rule_looks_at_the_first_line_only() {
        let english_title = "installed: 20261124-x version abc1234\n入れ替えました。\n";
        assert!(title_wrong_lang("ja", english_title));
        let japanese_title = "入れ替えました: 20261124-x\nThe hooks changed.\n";
        assert!(!title_wrong_lang("ja", japanese_title));
    }
}
