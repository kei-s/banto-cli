//! Parsing the decisions in the bodies of post question and final.
//!
//! ```text
//! ## Decision 1: title
//! - Decide: …
//! - Options: A / B / C (or leave the value empty and list them below, one per line, as "  - A")
//! - Recommend: …
//! - Why: …
//! - If not chosen: …
//! - Approval: merge, install (optional; without it, taken from `--approve X` in the options; "none" is [], and
//!   "none (a note)" is fine too; with neither, the decisions JSON has `"approve": null`)
//! - Undo: how the choice can be undone (optional)
//! - Unverified: what was not checked for this decision (optional)
//!
//! ## Work
//! - what was changed, in plain words (required for final, at least one item; optional for question)
//!
//! ## Checks
//! - how it was checked, and what was not (required for final like Work)
//!
//! ## History
//! … (required for final, optional for question; after the decisions)
//! ```
//!
//! An optional `## Next candidates` goes between `## Checks` and `## History`. [`sections`] reads the list sections for
//! `show <message ID> --json`.
//!
//! The Japanese words are read the same way (`## 判断点 N: 題`, `## 経緯・試験詳細`, `- 決めること:`, `- 選択肢:`,
//! `- 推奨:`, `- 理由:`, `- 選ばない場合:`, `- 要る承認:`, `- 戻し方:`, `- 未確認:`, `なし` for none). The decisions JSON in the ledger does not
//! depend on the language.

use serde::{Deserialize, Serialize};

use crate::message::APPROVALS;

pub const DECISION_HEAD_JA: &str = "## 判断点";
pub const HISTORY_HEAD_JA: &str = "## 経緯・試験詳細";
pub const DECISION_HEAD: &str = "## Decision";
pub const HISTORY_HEAD: &str = "## History";
pub const MAX_OPTIONS: usize = 3;

/// The fix for the format, in one line.
pub const FORMAT_FIX: &str = "Format: under \"## Decision N: title\" write \"- Decide:\", \"- Options: A / B\", \"- Recommend:\", \"- Why:\" and \"- If not chosen:\" (optionally \"- Approval: merge, install\" when an approval is needed, \"- Approval: none\" when not, \"- Undo:\" and \"- Unverified:\"), then \"## Work\" and \"## Checks\" (each a list of \"- \" items; required for final), optional \"## Next candidates\", and end with \"## History\"";

/// How the optional "- Approval:" of a decision says that no approval is needed, in Japanese.
pub const APPROVE_NONE_JA: &str = "なし";
/// How the optional "- Approval:" of a decision says that no approval is needed.
pub const APPROVE_NONE: &str = "none";

/// Whether a line (without surrounding spaces) is the history heading ([`HISTORY_HEAD`] or the Japanese
/// [`HISTORY_HEAD_JA`]).
pub fn is_history_head(t: &str) -> bool {
    t == HISTORY_HEAD_JA || t == HISTORY_HEAD
}

/// The headings of the readers section that finals had until docs/decisions/20261227-checks-right-before-merge.md. Read
/// only so that a stored final still parses.
const READERS_HEAD_JA: &str = "## 読み手";
const READERS_HEAD: &str = "## Readers";

fn is_readers_head(t: &str) -> bool {
    t == READERS_HEAD_JA || t == READERS_HEAD
}

/// Whether a line (without surrounding spaces) is the heading of the work or the checks section.
fn is_work_or_checks_head(t: &str) -> bool {
    t == crate::names::WORK_HEAD || t == crate::names::CHECKS_HEAD
}

/// The list sections of a question or final body (`show <message ID> --json`). A missing section is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sections {
    pub work: Vec<String>,
    pub checks: Vec<String>,
    pub next_candidates: Vec<crate::backlog::Cand>,
    pub history: Vec<String>,
}

/// Reads the list sections of a body. Next candidates are [`crate::backlog::parse_cands`] (empty when it fails).
pub fn sections(body: &str) -> Sections {
    Sections {
        work: list_items(body, |t| t == crate::names::WORK_HEAD).unwrap_or_default(),
        checks: list_items(body, |t| t == crate::names::CHECKS_HEAD).unwrap_or_default(),
        next_candidates: crate::backlog::parse_cands(body).unwrap_or_default(),
        history: list_items(body, is_history_head).unwrap_or_default(),
    }
}

/// The top-level `- ` items of the first section whose heading `is_head` takes, up to the next `## ` heading; an
/// indented line joins the item before it, other lines are skipped. None without the section.
fn list_items(body: &str, is_head: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    let mut lines = body.lines().skip_while(|l| !is_head(l.trim()));
    lines.next()?;
    let mut items: Vec<String> = Vec::new();
    for line in lines.take_while(|l| !l.starts_with("## ")) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(last) = items.last_mut() {
                last.push(' ');
                last.push_str(t);
            }
        } else if let Some(item) = t.strip_prefix("- ") {
            items.push(item.trim().to_string());
        }
    }
    Some(items)
}

/// For a decision heading, the rest after the heading word (` 1: title`). The English [`DECISION_HEAD`] only when a
/// space follows (so that `## Decisions` and the like are not read).
fn decision_head_rest(line: &str) -> Option<&str> {
    line.strip_prefix(DECISION_HEAD_JA).or_else(|| {
        line.strip_prefix(DECISION_HEAD)
            .filter(|r| r.starts_with(char::is_whitespace))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub n: u32,
    pub title: String,
    pub decide: String,
    pub options: Vec<String>,
    pub recommend: String,
    pub reason: String,
    pub if_not: String,
    /// the kinds of `--approve` the answer needs (only values of [`APPROVALS`], in that order, without duplicates); None
    /// when the decision says nothing about approval (no "Approval" line and no `--approve` in the options) and for old
    /// messages. Read it through [`Decision::approvals`], where None needs no approval like [].
    #[serde(default)]
    pub approve: Option<Vec<String>>,
    /// the number of the option the recommendation points to (from 1); None when it cannot be tied, and for old messages
    #[serde(default)]
    pub recommend_index: Option<u32>,
    /// whether and how the choice can be undone (the optional "- Undo:"); None when not written and for old messages
    #[serde(default)]
    pub undo: Option<String>,
    /// what was not checked for this decision (the optional "- Unverified:"); None when not written and for old messages
    #[serde(default)]
    pub unverified: Option<String>,
}

impl Decision {
    /// The kinds of `--approve` the answer needs; [] when the decision says nothing about approval.
    pub fn approvals(&self) -> &[String] {
        self.approve.as_deref().unwrap_or_default()
    }
}

/// A failure to parse decisions. `Approve` is an unknown or empty value in "Approval" or in the `--approve` of an option
/// (post exits 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    Format(String),
    Approve(String),
}

impl ParseError {
    pub fn msg(&self) -> &str {
        match self {
            ParseError::Format(m) | ParseError::Approve(m) => m,
        }
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.msg())
    }
}

impl From<String> for ParseError {
    fn from(m: String) -> Self {
        ParseError::Format(m)
    }
}

/// The five required fields (the first [`REQUIRED`]) and the optional "Approval", "Undo" and "Unverified".
const FIELDS: [(&str, &str); 8] = [
    ("decide", "決めること"),
    ("options", "選択肢"),
    ("recommend", "推奨"),
    ("reason", "理由"),
    ("if_not", "選ばない場合"),
    ("approve", "要る承認"),
    ("undo", "戻し方"),
    ("unverified", "未確認"),
];
/// The field names in error texts (in the order of [`FIELDS`]; the English words).
const FIELD_NAMES: [&str; 8] = [
    "Decide",
    "Options",
    "Recommend",
    "Why",
    "If not chosen",
    "Approval",
    "Undo",
    "Unverified",
];
const REQUIRED: usize = 5;
/// Other names of the fields (other name, position in [`FIELDS`]). A decision written with the old guide wording
/// "選ばない場合の影響" is read too. The shown names and error texts keep the names of [`FIELDS`]. The English words are
/// other names too, compared in any case.
const ALIASES: [(&str, usize); 9] = [
    ("選ばない場合の影響", 4),
    ("Decide", 0),
    ("Options", 1),
    ("Recommend", 2),
    ("Why", 3),
    ("If not chosen", 4),
    ("Approval", 5),
    ("Undo", 6),
    ("Unverified", 7),
];

/// The position in [`FIELDS`] of a field name (other names too).
fn field_index(key: &str) -> Option<usize> {
    let key = key.trim();
    FIELDS.iter().position(|(_, k)| *k == key).or_else(|| {
        ALIASES
            .iter()
            .find(|(a, _)| a.eq_ignore_ascii_case(key))
            .map(|(_, i)| *i)
    })
}

#[derive(Default)]
struct Draft {
    n: u32,
    title: String,
    fields: [Option<String>; 8],
    last: Option<usize>,
    /// the options listed as bullets under an empty "- Options:" (one bullet = one option)
    bullets: Vec<String>,
    /// closed by an empty line after "- Approval:", "- Undo:" or "- Unverified:" (up to the next field, lines that are not fields are skipped as prose and
    /// not added to the value)
    prose: bool,
}

const OPTIONS: usize = 1;
const APPROVE: usize = 5;

/// The fix for options whose form leaves them unclear.
fn options_fix(n: u32) -> String {
    format!(
        "decision {n}: \"- Options:\" mixes text on its first line with bullets, so the options are unclear (separate them on one line with \" / \" as in \"- Options: A / B\", or leave \"- Options:\" empty and list one per line below as \"  - A: …\")"
    )
}

fn split_colon(s: &str) -> Option<(&str, &str)> {
    let i = s.find([':', '：'])?;
    let c = s[i..].chars().next()?;
    Some((&s[..i], &s[i + c.len_utf8()..]))
}

fn finish(mut d: Draft) -> Result<Decision, ParseError> {
    let bullets = std::mem::take(&mut d.bullets);
    if !bullets.is_empty() {
        d.fields[OPTIONS] = Some(bullets.join("\n"));
    }
    let mut fields = d.fields.into_iter();
    let mut vals = Vec::with_capacity(REQUIRED);
    for (i, v) in fields.by_ref().take(REQUIRED).enumerate() {
        match v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            Some(s) => vals.push(s),
            None => {
                return Err(format!(
                    "decision {} has no \"- {}:\" or it is empty",
                    d.n, FIELD_NAMES[i]
                )
                .into());
            }
        }
    }
    let explicit = fields.next().flatten();
    let mut optional = fields.map(|v| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
    let undo = optional.next().flatten();
    let unverified = optional.next().flatten();
    let options: Vec<String> = if bullets.is_empty() {
        vals[1].split(" / ").map(|s| s.trim().to_string()).collect()
    } else {
        bullets.iter().map(|s| s.trim().to_string()).collect()
    };
    if options.iter().any(String::is_empty) || options.len() > MAX_OPTIONS {
        return Err(format!(
            "decision {}: up to {MAX_OPTIONS} options, separated by \" / \" or one bullet per line (no empty option)",
            d.n
        )
        .into());
    }
    let approve = match explicit {
        Some(v) => Some(approve_explicit(d.n, &v)?),
        None => Some(approve_in_options(d.n, &vals[1])?).filter(|a| !a.is_empty()),
    };
    let recommend_index = recommend_index(&vals[2], &options);
    let mut it = vals.into_iter();
    let decide = it.next().unwrap_or_default();
    let _ = it.next();
    Ok(Decision {
        n: d.n,
        title: d.title,
        decide,
        options,
        recommend: it.next().unwrap_or_default(),
        reason: it.next().unwrap_or_default(),
        if_not: it.next().unwrap_or_default(),
        approve,
        recommend_index,
        undo,
        unverified,
    })
}

/// Puts the approval values in the order of [`APPROVALS`] (one of each). Unknown values are refused.
fn order_approvals(n: u32, got: &[&str]) -> Result<Vec<String>, ParseError> {
    if let Some(bad) = got.iter().find(|v| !APPROVALS.contains(v)) {
        return Err(ParseError::Approve(format!(
            "decision {n}: approval \"{bad}\" is not allowed (use one of {})",
            APPROVALS.join(", ")
        )));
    }
    Ok(APPROVALS
        .iter()
        .filter(|a| got.contains(a))
        .map(|a| a.to_string())
        .collect())
}

/// How a note after "none" may begin (parentheses, a full stop, a dash, a colon, ※).
const NOTE_OPENERS: &[char] = &[
    '（', '(', '。', '．', '.', '—', '–', '―', '-', '：', ':', '※',
];

/// "none" or "`none`", and the same with a note after it ("none (the banto runs it)", "none.", "none — answer in text").
/// A value after it, as in "none, merge" or "nonemerge", is not this (it is checked as a value and refused).
fn is_approve_none(v: &str) -> bool {
    let v = v.trim().trim_start_matches('`');
    let en = v
        .get(..APPROVE_NONE.len())
        .filter(|h| h.eq_ignore_ascii_case(APPROVE_NONE))
        .map(|h| &v[h.len()..]);
    let Some(rest) = v.strip_prefix(APPROVE_NONE_JA).or(en) else {
        return false;
    };
    let rest = rest.trim_start_matches('`').trim_start();
    rest.is_empty() || rest.starts_with(NOTE_OPENERS)
}

/// "- Approval: merge, install". Separated by commas, ideographic commas or spaces. "none" (a note may follow) is [].
/// `--approve` and backquotes are skipped.
fn approve_explicit(n: u32, v: &str) -> Result<Vec<String>, ParseError> {
    if is_approve_none(v) {
        return Ok(Vec::new());
    }
    let toks: Vec<&str> = v
        .split(|c: char| c == ',' || c == '、' || c == '，' || c.is_whitespace())
        .map(|t| t.trim_matches('`'))
        .filter(|t| !t.is_empty() && *t != "--approve")
        .collect();
    if toks.is_empty() {
        return Err(ParseError::Approve(format!(
            "decision {n}: \"- Approval:\" is empty (write \"{APPROVE_NONE}\" when none is needed)"
        )));
    }
    order_approvals(n, &toks)
}

/// The values of `--approve X`, `--approve X,Y` (and `--approve=X`) in the text of the options. Both the approval of a
/// decision without "Approval" and the approval of the one option chosen in post answer are taken by this rule.
pub fn approve_in_options(n: u32, opts: &str) -> Result<Vec<String>, ParseError> {
    const FLAG: &str = "--approve";
    let mut got: Vec<&str> = Vec::new();
    let mut rest = opts;
    while let Some(i) = rest.find(FLAG) {
        let after = &rest[i + FLAG.len()..];
        let val = after
            .strip_prefix('=')
            .unwrap_or_else(|| after.trim_start_matches([' ', '\t']));
        let end = val
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ',' | '-' | '_')))
            .unwrap_or(val.len());
        let word = &val[..end];
        if word.is_empty() || word.starts_with('-') {
            return Err(ParseError::Approve(format!(
                "decision {n}: {FLAG} in the options has no value (e.g. {FLAG} merge)"
            )));
        }
        got.extend(word.split(',').filter(|t| !t.is_empty()));
        rest = &val[end..];
        // "merge, install" or "merge、install": after a separator and spaces, the next word is taken too when it is a
        // kind of approval. Any other word ends the value ("merge, then wait" is only merge).
        let mut after_sep = word.ends_with(',');
        loop {
            let next = if after_sep {
                Some(rest)
            } else {
                rest.strip_prefix([',', '，', '、'])
            };
            let Some(next) = next else { break };
            let next = next.trim_start_matches([' ', '\t']);
            let e = next
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
                .unwrap_or(next.len());
            if !APPROVALS.contains(&&next[..e]) {
                break;
            }
            got.push(&next[..e]);
            rest = &next[e..];
            after_sep = false;
        }
    }
    order_approvals(n, &got)
}

/// The `--approve` for the answer with the chosen options (decision number → option number, both from 1;
/// `show <ID> --answer-line`). Per decision: the `--approve X` in the chosen option's text when there is one, else the
/// decision's `approve` only when the chosen option is the recommendation (`recommend_index`). Their union in the order
/// of [`APPROVALS`] without duplicates. A missing decision or an option out of range is Err (with the fix text).
pub fn answer_approvals(
    pts: &[Decision],
    choice: &std::collections::BTreeMap<u32, u32>,
) -> Result<Vec<String>, String> {
    let mut got: Vec<String> = Vec::new();
    for (n, k) in choice {
        let p = pts
            .iter()
            .find(|p| p.n == *n)
            .ok_or_else(|| format!("no decision {n} (decisions are 1-{})", pts.len()))?;
        let opt = (*k as usize)
            .checked_sub(1)
            .and_then(|i| p.options.get(i))
            .ok_or_else(|| {
                format!(
                    "decision {n} has no option {k} (options are 1-{})",
                    p.options.len()
                )
            })?;
        let in_opt = approve_in_options(*n, opt).unwrap_or_default();
        if !in_opt.is_empty() {
            got.extend(in_opt);
        } else if p.recommend_index == Some(*k) {
            got.extend(p.approvals().iter().cloned());
        }
    }
    Ok(APPROVALS
        .iter()
        .filter(|a| got.iter().any(|g| g == *a))
        .map(|a| a.to_string())
        .collect())
}

/// The head label (`A`, `案A`, `A案`, `1`, `(A)`: one letter or one or two digits) in upper case. It is a label only when
/// the end or a separator follows (`)`, `:`, `.`, `、`, parentheses, a space), so `add …` is not read as A.
fn head_label(s: &str) -> Option<String> {
    let s = s.trim();
    let (s, closing) = match s.strip_prefix(['(', '（']) {
        Some(r) => (r, true),
        None => (s, false),
    };
    let s = s.strip_prefix('案').unwrap_or(s);
    let digits = s.chars().take_while(char::is_ascii_digit).count();
    let (label, rest) = if (1..=2).contains(&digits) {
        s.split_at(digits)
    } else if digits == 0 && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        s.split_at(1)
    } else {
        return None;
    };
    let rest = rest.strip_prefix('案').unwrap_or(rest);
    if closing && !rest.starts_with([')', '）']) {
        return None;
    }
    let ok = match rest.chars().next() {
        None => true,
        Some(c) => c.is_whitespace() || "）):：.．、,(（".contains(c),
    };
    ok.then(|| label.to_ascii_uppercase())
}

/// Ties the recommendation to an option number (from 1): only when the recommendation's text is the same as one option,
/// or its head label is the head label of exactly one option. None when it cannot be tied (better none than a wrong
/// one).
fn recommend_index(rec: &str, options: &[String]) -> Option<u32> {
    let rec = rec.trim().trim_matches(['`', '*']).trim();
    let one = |hits: Vec<usize>| (hits.len() == 1).then(|| crate::num::count_u32(hits[0]) + 1);
    let same: Vec<usize> = (0..options.len())
        .filter(|&i| options[i].trim() == rec)
        .collect();
    if !same.is_empty() {
        return one(same);
    }
    let want = head_label(rec)?;
    one((0..options.len())
        .filter(|&i| head_label(&options[i]).as_deref() == Some(want.as_str()))
        .collect())
}

/// Parses the body. `require_history` is true for final.
pub fn parse(body: &str, require_history: bool) -> Result<Vec<Decision>, ParseError> {
    let mut decisions = Vec::new();
    let mut cur: Option<Draft> = None;
    let mut history = false;
    for (lineno, raw) in body.lines().enumerate() {
        let line = raw.trim_end();
        let at = lineno + 1;
        if let Some(rest) = decision_head_rest(line) {
            if history {
                return Err(format!(
                    "line {at}: a decision comes after \"{HISTORY_HEAD}\" (history goes last)"
                )
                .into());
            }
            if let Some(d) = cur.take() {
                decisions.push(finish(d)?);
            }
            let (num, title) = split_colon(rest)
                .ok_or_else(|| format!("line {at}: not in the form \"## Decision N: title\""))?;
            let n: u32 = num
                .trim()
                .parse()
                .map_err(|_| format!("line {at}: the decision number is not a number"))?;
            let want = crate::num::count_u32(decisions.len()) + 1;
            if n != want {
                return Err(format!(
                    "line {at}: number the decisions in order from 1 (got {n} where {want} was expected)"
                )
                .into());
            }
            let title = title.trim();
            if title.is_empty() {
                return Err(format!("line {at}: decision {n} has an empty title").into());
            }
            cur = Some(Draft {
                n,
                title: title.to_string(),
                ..Draft::default()
            });
            continue;
        }
        if history {
            continue;
        }
        if is_readers_head(line.trim())
            || crate::backlog::is_cands_head(line.trim())
            || is_work_or_checks_head(line.trim())
        {
            // the readers (of old finals), next candidates, work and checks sections ([`sections`] reads their content)
            // close a decision and are skipped up to the next heading, like the preface
            if let Some(d) = cur.take() {
                decisions.push(finish(d)?);
            }
            continue;
        }
        if is_history_head(line.trim()) {
            if let Some(d) = cur.take() {
                decisions.push(finish(d)?);
            }
            history = true;
            continue;
        }
        let Some(d) = cur.as_mut() else {
            // before the first decision is the preface, which is allowed
            continue;
        };
        if line.starts_with("## ") {
            return Err(format!(
                "line {at}: unknown heading \"{line}\" inside decision {}",
                d.n
            )
            .into());
        }
        let t = line.trim_start();
        if t.is_empty() {
            // the value of "- Approval:" ends at an empty line, so a later paragraph or bullet list (examples and the like) does not
            // mix into it
            if d.last.is_some_and(|i| i >= APPROVE) {
                d.last = None;
                d.prose = true;
            }
            continue;
        }
        if let Some(item) = t.strip_prefix("- ")
            && let Some((key, val)) = split_colon(item)
            && let Some(i) = field_index(key)
        {
            if d.fields[i].is_some() {
                return Err(format!(
                    "line {at}: decision {} has \"- {}:\" twice",
                    d.n, FIELD_NAMES[i]
                )
                .into());
            }
            d.fields[i] = Some(val.trim().to_string());
            d.last = Some(i);
            d.prose = false;
            continue;
        }
        if d.last == Some(OPTIONS) {
            // the rest of "- Options:": with an empty value, bullets (one bullet = one option); a line after a bullet that is not a
            // bullet joins the bullet before it
            let bullet = t.strip_prefix("- ").or((t == "-").then_some(""));
            let head_empty = d.fields[OPTIONS].as_deref().is_none_or(str::is_empty);
            match bullet {
                Some(b) if head_empty => {
                    d.bullets.push(b.trim().to_string());
                    continue;
                }
                Some(_) => return Err(format!("line {at}: {}", options_fix(d.n)).into()),
                None => {
                    if let Some(last) = d.bullets.last_mut() {
                        if !last.is_empty() {
                            last.push(' ');
                        }
                        last.push_str(t);
                        continue;
                    }
                }
            }
        }
        match d.last {
            Some(i) => {
                let f = d.fields[i].get_or_insert_with(String::new);
                if !f.is_empty() {
                    f.push('\n');
                }
                f.push_str(t);
            }
            None if d.prose => continue,
            None => {
                return Err(format!(
                    "line {at}: under the title of decision {}, start with \"- Decide:\"",
                    d.n
                )
                .into());
            }
        }
    }
    if let Some(d) = cur.take() {
        decisions.push(finish(d)?);
    }
    if decisions.is_empty() {
        return Err(ParseError::Format(
            "no \"## Decision 1: title\" found".into(),
        ));
    }
    if require_history && !history {
        return Err(format!("final has no \"{HISTORY_HEAD}\" at the end").into());
    }
    if require_history {
        for head in [crate::names::WORK_HEAD, crate::names::CHECKS_HEAD] {
            if list_items(body, |t| t == head).is_none_or(|v| v.is_empty()) {
                return Err(format!(
                    "final has no \"{head}\" section with at least one \"- \" item"
                )
                .into());
            }
        }
    }
    Ok(decisions)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "\
前置き

## 判断点 1: 方式
- 決めること: どれで行くか
- 選択肢: 案A / 案B
- 推奨: 案A
- 理由: 速い
  しかも安い
- 選ばない場合: 案B で進める

## 判断点 2：名前
- 決めること：名前
- 選択肢: x / y / z
- 推奨: x
- 理由: 短い
- 選ばない場合: x

## Work
- 何かを変えた

## Checks
- テストを走らせた

## 経緯・試験詳細
## 何でも書ける
";

    #[test]
    fn parses_decisions() {
        let p = parse(OK, true).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].title, "方式");
        assert_eq!(p[0].options, vec!["案A", "案B"]);
        assert_eq!(p[0].reason, "速い\nしかも安い");
        assert_eq!(p[1].options.len(), 3);
        assert_eq!(p[1].decide, "名前");
    }

    /// Each fault alone makes the body fail: every fault body is a passing body with that one fault put in (the
    /// `require_history` of each pair is the same).
    #[test]
    fn rejects_malformed_decisions() {
        let one = "## 判断点 1: 題\n- 決めること: a\n- 選択肢: a / b\n- 推奨: a\n- 理由: r\n";
        let one_ok = format!("{one}- 選ばない場合: a\n");
        let late = "## 判断点 3: 遅い\n- 決めること: c\n- 選択肢: p / q\n- 推奨: p\n- 理由: r\n- 選ばない場合: p\n";
        // (passing body, the same body with one fault, require_history)
        let pairs = [
            // no "if not chosen"
            (one_ok.clone(), one.to_string(), false),
            // numbered out of order
            (OK.to_string(), OK.replace("判断点 2", "判断点 3"), true),
            // more than three options
            (
                OK.to_string(),
                OK.replace("x / y / z", "x / y / z / w"),
                true,
            ),
            // a complete decision after the history heading
            (OK.to_string(), format!("{OK}\n{late}"), true),
            // no decision at all
            (one_ok.clone(), "ただの文".to_string(), false),
            // an unknown heading between decisions
            (
                OK.to_string(),
                OK.replace("## 判断点 2：名前", "## 雑記\n## 判断点 2：名前"),
                true,
            ),
        ];
        for (good, bad, history) in &pairs {
            assert!(parse(good, *history).is_ok(), "{good}");
            assert!(parse(bad, *history).is_err(), "{bad}");
        }
        // the fields after the history heading are not read, so the late decision would also fail for its missing
        // fields; the error must be the one on the line of the late heading
        let at = OK.lines().count() + 2;
        let e = parse(&format!("{OK}\n{late}"), true).unwrap_err();
        assert!(e.msg().starts_with(&format!("line {at}:")), "{e}");
    }

    #[test]
    fn approve_none_with_note() {
        for v in [
            "なし",
            "`なし`",
            "なし。",
            "なし（banto が打つ）",
            "なし (後で)",
            "なし — 文で答える",
        ] {
            assert_eq!(approve_explicit(1, v), Ok(Vec::new()), "{v}");
        }
        for v in ["なし, merge", "なしmerge", "merge なし", "なし merge"] {
            assert!(
                matches!(approve_explicit(1, v), Err(ParseError::Approve(_))),
                "{v}"
            );
        }
        assert_eq!(
            approve_explicit(1, "install、merge").unwrap(),
            vec!["merge", "install"]
        );
    }

    #[test]
    fn approve_unsaid_is_null_and_none_is_empty() {
        let none = OK.replace(
            "- 選ばない場合: x\n",
            "- 選ばない場合: x\n- Approval: none\n",
        );
        let v = serde_json::to_value(parse(&none, true).unwrap()).unwrap();
        assert_eq!(v[0]["approve"], serde_json::Value::Null);
        assert_eq!(v[1]["approve"], serde_json::json!([]));
    }

    #[test]
    fn approve_none_then_prose_after_blank() {
        let body = "\
## 判断点 1: 順
- 決めること: 足すか
- 選択肢:
  - A: 足す
  - B: 足さない
- 推奨: A
- 理由: 先に要る
- 選ばない場合: 遅れる
- 要る承認: なし

打ち方（banto。A のとき）:
- `bnt queue unhold 80 && bnt queue hold 80 --reason 'after:q73,q79'`

## Work
- 足した

## Checks
- 試した

## 次の候補
- 何か

## 経緯・試験詳細
";
        let p = parse(body, true).unwrap();
        assert_eq!(p[0].approve, Some(Vec::new()));
    }

    #[test]
    fn history_required_for_final_only() {
        let body = OK.split(HISTORY_HEAD_JA).next().unwrap();
        assert!(parse(body, false).is_ok());
        assert!(parse(body, true).unwrap_err().msg().contains(HISTORY_HEAD));
    }

    #[test]
    fn readers_section_closes_a_decision_and_is_skipped() {
        let (head, tail) = OK.split_once(HISTORY_HEAD_JA).unwrap();
        let body = format!(
            "{head}{}\n- screen: 後で直す\n\n{HISTORY_HEAD_JA}{tail}",
            READERS_HEAD_JA
        );
        assert_eq!(parse(&body, true).unwrap(), parse(OK, true).unwrap());
        // an unknown heading inside a decision is still refused
        let (head, tail) = OK.split_once(crate::names::WORK_HEAD).unwrap();
        let body = format!("{head}## 何か\n\n{}{tail}", crate::names::WORK_HEAD);
        assert!(parse(&body, true).is_err());
    }

    #[test]
    fn final_needs_work_and_checks_items() {
        assert!(parse(OK, true).is_ok());
        for bad in [
            OK.replace("## Work\n- 何かを変えた\n", ""),
            OK.replace("## Checks\n- テストを走らせた\n", ""),
            OK.replace("- 何かを変えた\n", "何かを変えた\n"),
        ] {
            assert!(parse(&bad, true).is_err(), "{bad}");
            assert!(parse(&bad, false).is_ok(), "{bad}");
        }
    }

    #[test]
    fn sections_read_top_level_items() {
        let body = "\
## Decision 1: t
- Decide: d

## Work
- one
  more of one
- two
prose is skipped

## Checks
- ran it

## Next candidates
- later
  - Why: w
  - Job: j

## History
- h1
- h2
";
        let s = sections(body);
        assert_eq!(s.work, vec!["one more of one", "two"]);
        assert_eq!(s.checks, vec!["ran it"]);
        assert_eq!(s.next_candidates.len(), 1);
        assert_eq!(s.history, vec!["h1", "h2"]);
        assert_eq!(sections("no sections"), Sections::default());
    }

    fn opts(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn recommend_index_binds_only_clear_labels() {
        let o = opts(&["A) 作る", "B) 作らない"]);
        assert_eq!(recommend_index("A", &o), Some(1));
        assert_eq!(recommend_index("B) 作らない", &o), Some(2));
        assert_eq!(recommend_index("案B（安い）", &o), Some(2));
        assert_eq!(recommend_index("`b`", &o), Some(2));
        assert_eq!(recommend_index("C", &o), None);
        assert_eq!(
            recommend_index("作る", &o),
            None,
            "ラベルを外した本文は結ばない"
        );
        let o = opts(&["案A", "案B"]);
        assert_eq!(recommend_index("A案", &o), Some(1));
        let o = opts(&["1: 速い", "2: 安い"]);
        assert_eq!(recommend_index("2", &o), Some(2));
        // a head letter that is not a label (the a of add) or the same label twice is not tied
        let o = opts(&["add tests", "keep"]);
        assert_eq!(recommend_index("a", &o), None);
        assert_eq!(recommend_index("keep", &o), Some(2), "選択肢と同じ文");
        let o = opts(&["A) x", "A) y"]);
        assert_eq!(recommend_index("A", &o), None);
    }

    #[test]
    fn approve_values() {
        assert_eq!(
            approve_in_options(1, "A --approve=install / B `--approve merge`").unwrap(),
            vec!["merge", "install"]
        );
        assert_eq!(
            approve_in_options(1, "A --approve merge / B --approve merge").unwrap(),
            vec!["merge"]
        );
        assert!(matches!(
            approve_in_options(1, "A --approve / B"),
            Err(ParseError::Approve(_))
        ));
        assert_eq!(
            approve_in_options(1, "A (--approve merge, install)").unwrap(),
            vec!["merge", "install"]
        );
        assert_eq!(
            approve_in_options(1, "A (--approve merge, then wait)").unwrap(),
            vec!["merge"]
        );
        assert_eq!(
            approve_in_options(1, "A (--approve merge、 install)").unwrap(),
            vec!["merge", "install"]
        );
        assert!(matches!(
            approve_in_options(1, "A --approve foo"),
            Err(ParseError::Approve(_))
        ));
        assert_eq!(
            approve_explicit(1, "`--approve merge,install`").unwrap(),
            vec!["merge", "install"]
        );
        assert!(approve_explicit(1, "なし").unwrap().is_empty());
        assert!(matches!(
            approve_explicit(1, "ship"),
            Err(ParseError::Approve(_))
        ));
    }

    #[test]
    fn bullet_options_read_one_per_line() {
        let body = "\
## 判断点 1: 方式
- 決めること: どれで行くか
- 選択肢:
  - A: 作る
  - B: 残す --approve merge
    後で直す
  - C: やめる
- 推奨: B
- 理由: 速い
- 選ばない場合: A
";
        let p = parse(body, false).unwrap();
        assert_eq!(
            p[0].options,
            vec!["A: 作る", "B: 残す --approve merge 後で直す", "C: やめる"]
        );
        assert_eq!(p[0].recommend_index, Some(2));
        assert_eq!(p[0].approve, Some(vec!["merge".to_string()]));
    }

    #[test]
    fn rejects_options_mixing_text_and_bullets() {
        let body = "\
## 判断点 1: 方式
- 決めること: どれで行くか
- 選択肢: 次のどれか
  - A: 作る
  - B: 残す
- 推奨: B
- 理由: 速い
- 選ばない場合: A
";
        assert!(matches!(parse(body, false), Err(ParseError::Format(_))));
    }

    #[test]
    fn old_json_reads_with_defaults() {
        let old = r#"[{"n":1,"title":"t","decide":"d","options":["a"],"recommend":"a","reason":"r","if_not":"i"}]"#;
        let p: Vec<Decision> = serde_json::from_str(old).unwrap();
        assert_eq!(p[0].approve, None);
        assert_eq!(p[0].recommend_index, None);
        let v = serde_json::to_value(&p).unwrap();
        assert!(v[0]["recommend_index"].is_null());
    }

    #[test]
    fn accepts_if_not_alias() {
        let body = OK.replace(
            "- 選ばない場合: 案B で進める",
            "- 選ばない場合の影響: 案B で止まる",
        );
        let p = parse(&body, true).unwrap();
        assert_eq!(p[0].if_not, "案B で止まる");
    }
}
