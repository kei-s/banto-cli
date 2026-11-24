//! The worker's report file: its template, the fields that `bnt report` writes (BRANCH, HEAD, `## VERIFY`) and the check
//! of the template's fields. The worker writes only ASSUMED, CONCERNS and QUESTION (and the STATUS word).

use std::path::Path;

use crate::error::{Code, Fail, Res};
use crate::names::{self, BIN};

/// The fields the worker writes (the template puts [`PLACEHOLDER`] in them).
pub const FILL_SECTIONS: &[&str] = &["ASSUMED", "CONCERNS", "QUESTION"];
/// The mark of a place in the template to fill in.
pub const PLACEHOLDER: &str = "(unfilled)";

/// Whether a line of a section is still the template (holds [`PLACEHOLDER`], in any case).
pub fn has_placeholder(s: &str) -> bool {
    s.to_ascii_lowercase().contains(PLACEHOLDER)
}

/// Words that mean empty, in Japanese: a line of only one of them does not count as content.
const EMPTY_WORDS_JA: &[&str] = &["なし", "無し", "（なし）", "特になし"];
/// Words that mean empty: compared in any case, without a trailing `.`.
const EMPTY_WORDS: &[&str] = &["none", "(none)", "（none）", "n/a", "-"];

/// Whether a line of a section (without surrounding spaces and a leading `-` or `*`) means empty ([`EMPTY_WORDS_JA`],
/// [`EMPTY_WORDS`] or the template mark).
pub fn is_empty_word(t: &str) -> bool {
    if EMPTY_WORDS_JA.contains(&t) {
        return true;
    }
    let low = t.to_ascii_lowercase();
    let low = low.trim_end_matches('.').trim();
    EMPTY_WORDS.contains(&low) || low == PLACEHOLDER
}

/// The log where the worker keeps the output of VERIFY (`reports/<task>.worker-verify.log`; not the lead's verify log).
pub fn verify_log_path(reports_dir: &Path, task: &str) -> std::path::PathBuf {
    reports_dir.join(format!("{task}{}", names::WORKER_VERIFY_LOG_SUFFIX))
}

/// The one-line report step: run VERIFY with `bnt slot`, keep the log, then report.
pub fn report_step(bin: &str, verify: &str, log: &Path) -> String {
    let log = log.display();
    let verify = crate::slot::slot_arg(verify);
    format!("{bin} slot -- {verify} > {log} 2>&1; {bin} report --verify-log {log}")
}

const HEAD_NONE: &str = "none";

/// The template that `bnt worker` places: STATUS, BRANCH and HEAD filled in, a note that report writes VERIFY, and
/// [`PLACEHOLDER`] in the fields to write.
pub fn template(branch: Option<&str>, head: Option<&str>, step: &str) -> String {
    let mut s = format!(
        "STATUS: DONE\nBRANCH: {}\nHEAD: {}\n{} replace {PLACEHOLDER} (write none if nothing; do not delete sections). STATUS is DONE, BLOCKED or NEEDS_CONTEXT. {BIN} report writes BRANCH, HEAD and ## VERIFY -->\n\n## VERIFY\n\n({BIN} writes this with `{step}`)\n",
        branch.unwrap_or(HEAD_NONE),
        head.unwrap_or(HEAD_NONE),
        names::REPORT_TEMPLATE_MARK,
    );
    for w in FILL_SECTIONS {
        s.push_str(&format!("\n## {w}\n\n{PLACEHOLDER}\n"));
    }
    s
}

/// Whether the report started from the template (it has the mark line).
pub fn is_from_template(text: &str) -> bool {
    text.contains(names::REPORT_TEMPLATE_MARK)
}

/// Replaces the first line that starts with `KEY:` with `KEY: value` (or puts it after the STATUS line, or at the top).
fn set_head_line(text: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let line = format!("{key}: {value}");
    let prefix = format!("{key}:");
    if let Some(i) = lines.iter().position(|l| l.starts_with(&prefix)) {
        lines[i] = line;
    } else {
        let at = lines
            .iter()
            .position(|l| l.trim().starts_with("STATUS:"))
            .map_or(0, |i| i + 1);
        lines.insert(at, line);
    }
    lines.join("\n") + "\n"
}

/// Rewrites the BRANCH and HEAD lines with the current values (STATUS keeps the worker's word).
pub fn fill_heads(text: &str, branch: Option<&str>, head: Option<&str>) -> String {
    let t = set_head_line(text, "BRANCH", branch.unwrap_or(HEAD_NONE));
    set_head_line(&t, "HEAD", head.unwrap_or(HEAD_NONE))
}

/// The range of the `## <word>` section (its heading line, and the next heading of the same or a higher level). Lines
/// inside ``` are not read.
fn section(lines: &[&str], word: &str) -> Option<(usize, usize)> {
    let level = crate::workers::heading_levels(lines);
    let i = (0..lines.len()).find(|&i| {
        level[i] == Some(2) && lines[i].trim_start().trim_start_matches('#').trim() == word
    })?;
    let end = (i + 1..lines.len())
        .find(|&j| level[j].is_some_and(|l| l <= 2))
        .unwrap_or(lines.len());
    Some((i, end))
}

/// The sections that need the lead to decide ([`open_sections`] reads them).
pub const ASK_SECTIONS: &[&str] = &["QUESTION", "CONCERNS"];

/// The `## QUESTION` and `## CONCERNS` sections that have content (empty, "none" or the template count as empty).
pub fn open_sections(text: &str) -> Vec<&'static str> {
    let lines: Vec<&str> = text.lines().collect();
    ASK_SECTIONS
        .iter()
        .copied()
        .filter(|w| {
            section(&lines, w).is_some_and(|(i, end)| {
                lines[i + 1..end].iter().any(|l| {
                    let t = l.trim().trim_start_matches(['-', '*']).trim();
                    !t.is_empty() && !crate::workers::is_trailer(t) && !is_empty_word(t)
                })
            })
        })
        .collect()
}

pub struct VerifyLog {
    pub code: i32,
    pub cmd: String,
    pub tail: String,
}

/// Reads the VERIFY log (with the end line of `bnt slot`, [`crate::slot::exit_line`]). No log, an unreadable one or no
/// end line fails with exit 5 and the fix.
pub fn read_verify_log(path: &Path, step: &str) -> Res<VerifyLog> {
    let text = std::fs::read_to_string(path).map_err(|_| {
        Fail::new(
            Code::Guard,
            format!(
                "no VERIFY log, or cannot read it: {} (the report was not posted)",
                path.display()
            ),
            format!("run VERIFY, keep its log, then report: {step}"),
        )
    })?;
    let lines: Vec<&str> = text.lines().collect();
    let Some((i, (code, cmd))) = lines
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, l)| crate::slot::parse_exit_line(l).map(|x| (i, x)))
    else {
        return Err(Fail::new(
            Code::Guard,
            format!(
                "the VERIFY log {} has no {BIN} slot end line (it ran outside {BIN} slot, or no slot came and it did not run. The report was not posted)",
                path.display()
            ),
            format!("run it again the same way and report: {step}"),
        ));
    };
    let mut body = &lines[..i];
    while body.last().is_some_and(|l| l.trim().is_empty()) {
        body = &body[..body.len() - 1];
    }
    let from = body
        .len()
        .saturating_sub(crate::limits::REPORT_VERIFY_TAIL_LINES);
    Ok(VerifyLog {
        code,
        cmd,
        tail: body[from..].join("\n"),
    })
}

/// Replaces the `## VERIFY` section of the report with the log's result (or adds it before the first `## ` section, or at
/// the end).
pub fn set_verify(text: &str, v: &VerifyLog, log: &Path) -> String {
    let sec = format!(
        "## VERIFY\n\nCommand: {0}\nExit code: {1}\nOutput tail (up to the last {3} lines of {2}):\n\n```\n{4}\n```\n",
        v.cmd,
        v.code,
        log.display(),
        crate::limits::REPORT_VERIFY_TAIL_LINES,
        v.tail
    );
    let lines: Vec<&str> = text.lines().collect();
    let (before, after): (&[&str], &[&str]) = match section(&lines, "VERIFY") {
        Some((i, end)) => (&lines[..i], &lines[end..]),
        None => {
            let level = crate::workers::heading_levels(&lines);
            match (0..lines.len()).find(|&i| level[i] == Some(2)) {
                Some(i) => (&lines[..i], &lines[i..]),
                None => (&lines[..], &[]),
            }
        }
    };
    let mut out = before.join("\n");
    while out.ends_with('\n') {
        out.pop();
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&sec);
    if !after.is_empty() {
        out.push('\n');
        out.push_str(&after.join("\n"));
        out.push('\n');
    }
    out
}

/// For a report that started from the template, refuses (exit 5) a field of [`FILL_SECTIONS`] that is missing, still the
/// template or empty. A report without the template mark (the worker wrote the whole file) is not checked.
pub fn template_gaps(text: &str, path: &Path) -> Option<Fail> {
    if !is_from_template(text) {
        return None;
    }
    let lines: Vec<&str> = text.lines().collect();
    let gaps: Vec<&str> = FILL_SECTIONS
        .iter()
        .copied()
        .filter(|w| match section(&lines, w) {
            None => true,
            Some((i, end)) => {
                let body = lines[i + 1..end].join("\n");
                body.trim().is_empty() || has_placeholder(&body)
            }
        })
        .collect();
    if gaps.is_empty() {
        return None;
    }
    Some(Fail::new(
        Code::Guard,
        format!(
            "report sections {} are missing or still the template (the report was not posted; the file was kept)",
            gaps.join(", ")
        ),
        format!(
            "fill the {1} sections (`## ASSUMED` and so on) in {0} (replace {PLACEHOLDER}; write none if nothing; do not delete sections), then {BIN} report again",
            path.display(),
            gaps.join(", ")
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_with_only_none_is_not_asking() {
        let text = "STATUS: DONE\n\n## QUESTION\n\nnone\n\n## CONCERNS\n\nなし\n";
        assert_eq!(open_sections(text), Vec::<&str>::new());
    }

    #[test]
    fn english_template_left_unfilled_is_refused() {
        let text = "STATUS: DONE\nBRANCH: b\nHEAD: h\n<!-- bnt report template: replace (unfilled) -->\n\n## VERIFY\n\nx\n\n## ASSUMED\n\n(unfilled)\n\n## CONCERNS\n\nnone\n\n## QUESTION\n\nnone\n";
        assert!(template_gaps(text, Path::new("r.md")).is_some());
    }
}
