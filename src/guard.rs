//! The rules of the approval guard (config `[[guard]]`) and how a tool call is matched against them.
//! The decision (role and approval) is made in `pretool`; this module only says whether the tool name and the text of
//! the tool input match a rule's patterns. The `category` is the name of an always-ask item; matching does not depend
//! on it. The guard protects against an agent's slip, not an attacker: a name built by string joins, variables,
//! getattr, eval or inside a script file is not seen.
//!
//! A pattern is a glob: `*` is any run (newlines too), `?` one character, anything else itself (case-insensitive). It
//! matches the **whole** text, so write `*` on both sides to match in the middle (`"*aws * ce *"`). A ` * ` between
//! spaces also matches a single space (`aws * ce` matches both `aws ce` and `aws --region x ce`), to skip words.

use serde_json::Value;

/// One rule (an item of `[[guard]]` that could be read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// The name of the always-ask item (approved with `--approve <category>`).
    pub category: String,
    /// Tool name patterns (exact; a trailing `*` matches a prefix).
    pub tools: Vec<String>,
    /// Patterns for the text of the tool input (any one matching is a hit).
    pub matches: Vec<String>,
    /// The one line shown as the reason of a deny or ask.
    pub why: Option<String>,
}

/// The rule and the pattern that matched.
#[derive(Debug, Clone, Copy)]
pub struct Hit<'a> {
    pub rule: &'a Rule,
    pub pat: &'a str,
}

/// Whether the tool name matches one of the patterns (exact; a trailing `*` matches a prefix).
pub fn tool_matches(tool: &str, pats: &[String]) -> bool {
    pats.iter().any(|t| match t.strip_suffix('*') {
        Some(p) => tool.starts_with(p),
        None => tool == t,
    })
}

/// All string values of tool_input joined, nested ones too (it does not rely on key names).
fn strings_of(v: &Value) -> String {
    fn walk(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => {
                out.push_str(s);
                out.push('\n');
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(m) => m.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    walk(v, &mut out);
    out
}

/// The text to match: the command for Bash, else the joined string values of tool_input. None for Bash without a
/// command.
pub fn input_text(tool: &str, tool_input: Option<&Value>) -> Option<String> {
    if tool == "Bash" {
        return tool_input
            .and_then(|t| t.get("command"))
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    Some(tool_input.map(strings_of).unwrap_or_default())
}

/// The first rule from the top that matches. The text is built only once a rule's tool name matches.
pub fn first_hit<'a>(rules: &'a [Rule], tool: &str, tool_input: Option<&Value>) -> Option<Hit<'a>> {
    let text: std::cell::OnceCell<Option<String>> = std::cell::OnceCell::new();
    for r in rules {
        if !tool_matches(tool, &r.tools) {
            continue;
        }
        let Some(t) = text.get_or_init(|| input_text(tool, tool_input)) else {
            return None;
        };
        if let Some(p) = r.matches.iter().find(|p| glob(p, t)) {
            return Some(Hit { rule: r, pat: p });
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok {
    Lit(char),
    One,
    Any,
    /// ` * `: one space, or space, any run, space.
    Gap,
}

fn lower(s: &str) -> Vec<char> {
    s.chars().flat_map(char::to_lowercase).collect()
}

fn tokens(pat: &str) -> Vec<Tok> {
    let p = lower(pat);
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&c) = p.get(i) {
        if c == ' ' && p.get(i + 1) == Some(&'*') && p.get(i + 2) == Some(&' ') {
            out.push(Tok::Gap);
            i += 3;
            continue;
        }
        out.push(match c {
            '*' => Tok::Any,
            '?' => Tok::One,
            _ => Tok::Lit(c),
        });
        i += 1;
    }
    out
}

/// Whether the pattern matches the whole text (case-insensitive). It steps a table one token at a time, so it ends in
/// text length × pattern length.
pub fn glob(pat: &str, text: &str) -> bool {
    let t = lower(text);
    let n = t.len();
    // cur[i]: the pattern so far matches the first i characters of the text.
    let mut cur = vec![false; n + 1];
    cur[0] = true;
    for tok in tokens(pat) {
        let mut next = vec![false; n + 1];
        match tok {
            Tok::Lit(c) => {
                for i in 0..n {
                    next[i + 1] = cur[i] && t[i] == c;
                }
            }
            Tok::One => next[1..].copy_from_slice(&cur[..n]),
            Tok::Any => {
                let mut seen = false;
                for i in 0..=n {
                    seen |= cur[i];
                    next[i] = seen;
                }
            }
            Tok::Gap => {
                // One space.
                for i in 0..n {
                    next[i + 1] = cur[i] && t[i] == ' ';
                }
                // Space, any run, space.
                let mut seen = false;
                for i in 0..n {
                    let opened = i > 0 && cur[i - 1] && t[i - 1] == ' ';
                    seen |= opened;
                    if seen && t[i] == ' ' {
                        next[i + 1] = true;
                    }
                }
            }
        }
        cur = next;
    }
    cur[n]
}

#[cfg(test)]
mod tests {
    use super::glob;

    /// The cost API examples can be written as globs (expected values written by hand).
    #[test]
    fn aws_examples_are_written_with_globs() {
        let ce = "*aws * ce *";
        assert!(glob(ce, "aws ce get-cost-and-usage --granularity DAILY"));
        assert!(glob(
            ce,
            "cd x && AWS --region us-east-1 ce get-cost-forecast"
        ));
        assert!(!glob(ce, "aws s3 ls"));
        assert!(!glob(ce, "aws s3 cp --source x y"));
        assert!(glob(
            "*client(*'ce'*",
            "import boto3\nc = boto3.client('ce')\n"
        ));
        assert!(glob("*service_name=*ce*", "call(service_name=\"ce\")"));
        assert!(glob(
            "*budgets * create-budget-action*",
            "aws budgets create-budget-action --account-id 1"
        ));
        assert!(glob("a?c", "abc"));
        assert!(!glob("a?c", "ac"));
    }
}
