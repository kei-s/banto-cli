//! Limits the Bash of the workers and reviewers of a kind scratch job to a read-only allowlist (called from
//! [`crate::pretool::decide`] in PreToolUse).
//!
//! - The words are read with [`crate::pretool::split_strict`]; any part it cannot read is refused
//! - `NAME=<literal value>` right after a separator is remembered, and a later `$NAME`, `${NAME}` (and `$HOME`) is
//!   replaced with the value before matching
//! - When the first word of a simple command in any part is not in the table, it is refused; when it is in the table, a
//!   refused argument still refuses it
//! - The only ways to write are redirections to a literal path under the roots it may write, `mkdir -p` and
//!   `tar -x -C`
//! - [`check`] reads neither the ledger nor env (only the root check follows the real paths of files)

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::context::RoleKind;
use crate::names;
use crate::pretool::{self, Item, Op, StrictCmd, Word};

/// The input of the check (besides the command string).
pub struct Ctx<'a> {
    /// the cwd of the hook input
    pub cwd: Option<&'a Path>,
    pub home: Option<&'a Path>,
    /// the roots it may write (the job's reports/, its own workspace, the scratchpad)
    pub roots: &'a [PathBuf],
    /// the VERIFY of its own task (tasks.verify of the ledger; empty when unknown, and then `bnt slot` does not pass)
    pub verify: &'a str,
}

/// The kind of fix (picks what matched and the fix in the refusal text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// a command not in the table (commands written as paths too)
    NotListed,
    /// a wrapper (`command`, `env`, `xargs`, `sh`, …)
    Wrapper,
    /// a refused argument (also forms of subcommands not in the table)
    RefusedArg,
    /// unreadable words (substitutions, undefined variables, loops, parentheses, unclosed quotes, …)
    Unreadable,
    /// a write outside the roots it may write
    OutsideRoots,
    /// what follows `bnt slot` is not the VERIFY of its own task
    SlotVerify,
}

impl Fix {
    fn kind(self) -> &'static str {
        match self {
            Fix::NotListed => "a command not on the list",
            Fix::Wrapper => "a wrapper",
            Fix::RefusedArg => "a refused argument",
            Fix::Unreadable => "shell syntax it does not read",
            Fix::OutsideRoots => "a write outside the writable roots",
            Fix::SlotVerify => "a slot command that is not the brief's VERIFY",
        }
    }

    /// The fix (`who` is worker or reviewer; they raise a need in different forms).
    fn how(self, who: &str) -> String {
        let rep = names::REPORTS_DIR;
        match self {
            Fix::NotListed => format!(
                "read files with Read, search with rg or Grep, and write with Write under {rep}/; \
                 if the task has to run or write something, {} with what and why \
                 (the lead decides whether it becomes a kind repo or machine job)",
                if who == RoleKind::Reviewer.as_str() {
                    pretool::reviewer_raise()
                } else {
                    "set STATUS: BLOCKED and write it under ## QUESTION".into()
                }
            ),
            Fix::Wrapper => "drop the wrapper and write the command directly".into(),
            Fix::RefusedArg => format!(
                "drop that argument (for gh use a GET or gh pr view --json; for git redirect the output into {rep}/ instead of --output)"
            ),
            Fix::Unreadable => {
                "split it into simple commands joined by &&, ; or | and write values literally \
                 (no substitutions, loops, functions or undefined variables)"
                    .into()
            }
            Fix::OutsideRoots => {
                format!("write under {rep}/ or the scratchpad, with an absolute path")
            }
            Fix::SlotVerify => {
                "pass the brief's VERIFY as it is (to run something else, ask under ## QUESTION)"
                    .into()
            }
        }
    }
}

/// A refusal (what matched and the kind of fix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub fix: Fix,
    pub what: String,
}

impl Refusal {
    /// The one sentence of the PreToolUse deny reason (`who` is worker or reviewer).
    pub fn reason(&self, who: &str) -> String {
        format!(
            "In a scratch job the {who}'s Bash may run only the read-only allowlist ({}: {}); fix: {}.",
            self.fix.kind(),
            self.what,
            self.fix.how(who)
        )
    }
}

type Res = Result<(), Refusal>;

fn refuse(fix: Fix, what: impl Into<String>) -> Res {
    Err(Refusal {
        fix,
        what: what.into(),
    })
}

/// The `bnt` subcommands that pass.
const BANTO_SUBS: &[&str] = &[
    "next",
    "show",
    "status",
    "help",
    "report",
    "post",
    "ask-delete",
    "queue",
    "slot",
    "inbox",
    "version",
    "whoami",
];

/// The `git` subcommands that pass.
const GIT_SUBS: &[&str] = &[
    "log",
    "show",
    "diff",
    "status",
    "rev-parse",
    "rev-list",
    "ls-files",
    "ls-tree",
    "cat-file",
    "blame",
    "grep",
    "describe",
    "merge-base",
    "shortlog",
    "show-ref",
    "for-each-ref",
    "name-rev",
    "range-diff",
    "diff-tree",
    "branch",
];
/// Arguments that may come before a `git` subcommand (`-C <path>` is handled apart).
const GIT_PREFIX_FLAGS: &[&str] = &["--no-pager", "--no-optional-locks"];
/// The refused long arguments of `git` (words that start with these).
const GIT_REFUSED_LONG: &[&str] = &[
    "--config-env",
    "--output",
    "--exec",
    "--ext-diff",
    "--textconv",
    "--upload-pack",
    "--receive-pack",
    "--open-files-in-pager",
];
/// The listing arguments of `git branch` (`--contains` and `--merged` take one value).
const GIT_BRANCH_FLAGS: &[&str] = &["-a", "-r", "--all", "--remotes", "--list", "-v", "-vv"];
const GIT_BRANCH_VALUE_FLAGS: &[&str] = &["--contains", "--merged"];

/// The `<group> <verb>` of `gh` that pass (`search` with any verb; `api` is handled apart).
const GH_SUBS: &[(&str, &[&str])] = &[
    ("pr", &["view", "list", "checks", "diff"]),
    ("issue", &["view", "list"]),
    ("run", &["view", "list"]),
    ("repo", &["view"]),
    ("release", &["view", "list"]),
];
/// The refused long arguments of `gh` (words that start with these).
const GH_REFUSED_LONG: &[&str] = &[
    "--method",
    "--input",
    "--field",
    "--raw-field",
    "--web",
    "--hostname",
];
/// The letters refused in a single-`-` cluster of `gh` (`-X`, `-f`, `-F`).
const GH_REFUSED_SHORT: &str = "XfF";

/// Commands that pass with any arguments.
const ANY_ARGS: &[&str] = &[
    "grep", "egrep", "fgrep", "cat", "head", "tail", "wc", "ls", "stat", "du", "cut", "tr", "diff",
    "cmp", "comm", "nl", "basename", "dirname", "realpath", "readlink", "pwd", "date", "echo",
    "true", "test", "[", "jq", "which",
];

/// The receivers that take `$?` as text.
const STATUS_HEADS: &[&str] = &["echo", "printf"];

/// Wrappers (refused without reading inside; the fix is "remove it and write the command directly").
const WRAPPERS: &[&str] = &[
    "env",
    "xargs",
    "nohup",
    "timeout",
    "gtimeout",
    "time",
    "command",
    "builtin",
    "exec",
    "eval",
    "source",
    ".",
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "sudo",
    "doas",
    "nice",
    "stdbuf",
    "unbuffer",
    "setsid",
    "caffeinate",
    "chronic",
];

/// Reserved words as the first word (unquoted; control syntax is not read).
const RESERVED: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "function", "select", "{", "}", "!", "[[", "]]", "coproc",
];

/// The characters of the value of a literal assignment.
fn literal_value(v: &str) -> bool {
    !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./:~+@%,-".contains(c))
}

/// Names that must not be assigned (special shell variables, and environment variables that change how children
/// behave).
const ASSIGN_REFUSED: &[&str] = &[
    "PATH",
    "FPATH",
    "CDPATH",
    "MANPATH",
    "MAILPATH",
    "MODULE_PATH",
    "IFS",
    "HOME",
    "ENV",
    "SHELL",
    "SHELLOPTS",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "PROMPT",
    "RPROMPT",
    "TMPDIR",
    "TMPPREFIX",
    "PWD",
    "OLDPWD",
    "HISTFILE",
    "NULLCMD",
    "READNULLCMD",
    "PAGER",
    "MANPAGER",
    "EDITOR",
    "VISUAL",
    "LANG",
    "TERM",
    "TZ",
    "POSIXLY_CORRECT",
    "GLOBIGNORE",
    "FIGNORE",
    "PSVAR",
    "ZDOTDIR",
];
/// Heads of names that must not be assigned.
const ASSIGN_REFUSED_PREFIX: &[&str] = &[
    "BASH", "ZSH", "GIT_", "GH_", "LD_", "DYLD_", "BANTO_", "CLAUDE", "LESS", "LC_", "PROMPT_",
    "SSH_", "XDG_", "NODE", "PYTHON", "PERL", "RUBY", "CARGO", "RUST", "MISE", "SQLITE", "JQ_",
    "TAR_", "RIPGREP", "HOMEBREW",
];

/// A name starts with an upper-case letter, `[A-Z][A-Z0-9_]*` (to avoid zsh's lower-case special arrays such as `path`).
fn assignable(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !ASSIGN_REFUSED.contains(&name)
        && !ASSIGN_REFUSED_PREFIX.iter().any(|p| name.starts_with(p))
}

/// The refused expressions of `find`.
const FIND_REFUSED: &[&str] = &[
    "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf", "-fls",
];

/// The long arguments of `tar` that pass (exact; ones that take a `=` value up to the `=`). Other long arguments are
/// refused, aliases (bsdtar's `--cd`) and abbreviations (`--direc`, `--use-compress`) included. The target is given only
/// with `-C`.
const TAR_LONG: &[&str] = &[
    "--list",
    "--extract",
    "--gzip",
    "--gunzip",
    "--bzip2",
    "--xz",
    "--zstd",
    "--verbose",
    "--to-stdout",
    "--no-same-owner",
    "--no-same-permissions",
    "--strip-components=",
    "--exclude=",
    "--file=",
];
/// The letters refused in a `tar` cluster (`-P`, `-I`, `-F` (--info-script) and a `C` inside a cluster).
const TAR_REFUSED_SHORT: &str = "PIFC";

/// Devices that count as writable.
const DEVICES: &[&str] = &["/dev/null", "/dev/stdout", "/dev/stderr"];

/// None when it passes the allowlist; otherwise what matched and the kind of fix.
pub fn check(cmd: &str, ctx: &Ctx) -> Option<Refusal> {
    run(cmd, ctx).err()
}

fn run(cmd: &str, ctx: &Ctx) -> Res {
    let items = pretool::split_strict(cmd);
    // the forms it cannot read come first (so that a function definition `f(){ …; }` does not show up as "`f` not listed")
    let mut cmds: Vec<&StrictCmd> = Vec::new();
    for it in &items {
        match it {
            Item::Strict(c) => cmds.push(c.as_ref()),
            Item::Unreadable(s) => return refuse(Fix::Unreadable, s.clone()),
            Item::Open | Item::Close => return refuse(Fix::Unreadable, "( … )"),
            Item::Bg => return refuse(Fix::Unreadable, "a background &"),
            Item::Cmd(w) => return refuse(Fix::Unreadable, w.join(" ")),
        }
    }
    let mut st = State {
        vars: HashMap::new(),
        cwd: ctx.cwd.map(pretool::normalize),
        cd_seen: false,
    };
    for (k, c) in cmds.iter().enumerate() {
        let piped = c.after == Op::Pipe || cmds.get(k + 1).is_some_and(|n| n.after == Op::Pipe);
        one(c, piped, &mut st, ctx)?;
    }
    Ok(())
}

struct State {
    /// folded literal assignments (name → (value, the text as written)); the text before `~` became HOME is used for the
    /// target form
    vars: HashMap<String, (String, String)>,
    cwd: Option<PathBuf>,
    /// there was a cd before (a failed cd still runs the rest, so relative targets are not read)
    cd_seen: bool,
}

/// A word after the replacements.
#[derive(Clone)]
struct Expanded {
    text: String,
    /// the word with the variables folded back to their written text (`$HOME` as `~`); the target form ([`plain_target`])
    /// looks at this
    raw: String,
    /// holds quotes or `\`
    quoted: bool,
    /// a glob outside quotes (not the `?` of `$?`, nor a word that is just `[`)
    glob: bool,
    /// holds `$?`
    status: bool,
}

fn expand(w: &Word, st: &State, home: Option<&Path>) -> Result<Expanded, Refusal> {
    if w.meta.subst {
        return Err(Refusal {
            fix: Fix::Unreadable,
            what: format!("a substitution in {}", w.text),
        });
    }
    let chars: Vec<char> = w.text.chars().collect();
    let mut out = String::new();
    let mut raw = String::new();
    let mut status = false;
    let mut skip: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !w.meta.dollars.contains(&i) {
            out.push(chars[i]);
            raw.push(chars[i]);
            i += 1;
            continue;
        }
        let bad = |s: String| Refusal {
            fix: Fix::Unreadable,
            what: s,
        };
        let (name, end) = match chars.get(i + 1) {
            Some('?') => {
                status = true;
                skip.push(i + 1);
                out.push_str("$?");
                raw.push_str("$?");
                i += 2;
                continue;
            }
            Some('{') => {
                let close = chars[i + 2..]
                    .iter()
                    .position(|c| *c == '}')
                    .map(|p| i + 2 + p)
                    .ok_or_else(|| bad(w.text.clone()))?;
                (chars[i + 2..close].iter().collect::<String>(), close + 1)
            }
            Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
                let mut j = i + 1;
                while chars
                    .get(j)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    j += 1;
                }
                (chars[i + 1..j].iter().collect::<String>(), j)
            }
            _ => return Err(bad(format!("a variable in {}", w.text))),
        };
        let (value, written) = match st.vars.get(&name) {
            Some(v) => v.clone(),
            None if name == "HOME" => home
                .map(|h| (h.to_string_lossy().into_owned(), "~".to_string()))
                .ok_or_else(|| bad(format!("${name}")))?,
            None => return Err(bad(format!("an undefined variable ${name}"))),
        };
        out.push_str(&value);
        raw.push_str(&written);
        i = end;
    }
    // `{` only in the forms the shell expands (`{a,b}`, `{1..3}`)
    let brace = |g: usize| {
        let rest: String = chars[g + 1..].iter().take_while(|c| **c != '}').collect();
        chars[g + 1..].contains(&'}') && (rest.contains(',') || rest.contains(".."))
    };
    let glob = w.text != "["
        && w.meta
            .globs
            .iter()
            .any(|g| !skip.contains(g) && (chars.get(*g) != Some(&'{') || brace(*g)));
    Ok(Expanded {
        text: out,
        raw,
        quoted: w.meta.quoted,
        glob,
        status,
    })
}

/// Whether the word is an assignment (no quotes in the name part).
fn assignment(w: &Word) -> Option<(&str, &str)> {
    let (k, v) = w.text.split_once('=')?;
    let ok = !k.is_empty()
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !k.starts_with(|c: char| c.is_ascii_digit())
        && w.meta.quote_at.is_none_or(|q| q > k.chars().count());
    ok.then_some((k, v))
}

fn one(c: &StrictCmd, piped: bool, st: &mut State, ctx: &Ctx) -> Res {
    let n_assign = c
        .words
        .iter()
        .take_while(|w| assignment(w).is_some())
        .count();
    if n_assign > 0 {
        fold(c, n_assign, piped, st, ctx)?;
    }
    for r in &c.redirs {
        let t = expand(&r.target, st, ctx.home)?;
        if r.writes() {
            write_target(&t, st, ctx)?;
        }
    }
    if c.words.is_empty() || n_assign > 0 {
        return Ok(());
    }
    let ws: Vec<Expanded> = c
        .words
        .iter()
        .map(|w| expand(w, st, ctx.home))
        .collect::<Result<_, _>>()?;
    let head = &ws[0];
    if head.glob {
        return refuse(
            Fix::Unreadable,
            format!("a glob in the command name {}", head.text),
        );
    }
    let raw = &c.words[0];
    let name = if is_banto_bin(&head.text, ctx.home) {
        names::BIN
    } else {
        head.text.as_str()
    };
    if WRAPPERS.contains(&name) {
        return refuse(Fix::Wrapper, name);
    }
    if !raw.meta.quoted && RESERVED.contains(&name) {
        return refuse(Fix::Unreadable, name);
    }
    if name.contains('/') {
        return refuse(Fix::NotListed, name);
    }
    if ws.iter().any(|w| w.status) && !STATUS_HEADS.contains(&name) {
        return refuse(Fix::Unreadable, format!("$? after {name}"));
    }
    let args: Vec<&str> = ws[1..].iter().map(|w| w.text.as_str()).collect();
    let globs: Vec<bool> = ws[1..].iter().map(|w| w.glob).collect();
    let a = Args {
        name,
        v: &args,
        glob: &globs,
        ex: &ws[1..],
    };
    match name {
        n if n == names::BIN => banto(&a, ctx),
        "git" => git(&a),
        "gh" => gh(&a),
        "rg" => a.refused(&["--pre", "--search-zip", "--hostname-bin"], "z"),
        "sort" => a.refused(&["--output", "--compress-program"], "o"),
        "base64" => a.refused(&["--output"], "o"),
        // the table says "any", but it has an argument that writes a file
        "tree" => a.refused(&["--output"], "o"),
        "file" => a.refused(&["--compile"], "C"),
        "printf" => a.refused(&[], "v"),
        "uniq" => uniq(&a),
        "find" => find(&a),
        "sed" => sed(&a),
        "tar" => tar(&a, st, ctx),
        "cd" => cd(&a, st, ctx),
        "mkdir" => mkdir(&a, st, ctx),
        n if ANY_ARGS.contains(&n) => Ok(()),
        _ => refuse(Fix::NotListed, name),
    }
}

/// Remembers a literal assignment right after a separator. An assignment before a command, after a condition or inside a
/// pipe is refused.
fn fold(c: &StrictCmd, n_assign: usize, piped: bool, st: &mut State, ctx: &Ctx) -> Res {
    let first = &c.words[0].text;
    if n_assign < c.words.len() {
        return refuse(Fix::Unreadable, format!("{first} before a command"));
    }
    if !matches!(c.after, Op::Start | Op::Semi) || piped {
        return refuse(
            Fix::Unreadable,
            format!("{first} after && or || or in a pipe"),
        );
    }
    for w in &c.words {
        let (k, v) = assignment(w).unwrap_or_default();
        let eq = k.chars().count();
        let plain = !w.meta.subst
            && !w.meta.dollars.iter().any(|d| *d > eq)
            && !w.meta.globs.iter().any(|g| *g > eq);
        // `~` only as a leading `~` or `~/` (the shell turns those into HOME on assignment)
        let tilde_ok = v
            .char_indices()
            .all(|(i, ch)| ch != '~' || (i == 0 && (v.len() == 1 || v[1..].starts_with('/'))));
        if !assignable(k) || !plain || !literal_value(v) || !tilde_ok {
            return refuse(Fix::Unreadable, w.text.clone());
        }
        let value = match (v.strip_prefix('~'), ctx.home) {
            (Some(rest), Some(h)) => format!("{}{rest}", h.to_string_lossy()),
            (Some(_), None) => return refuse(Fix::Unreadable, w.text.clone()),
            (None, _) => v.to_string(),
        };
        st.vars.insert(k.to_string(), (value, v.to_string()));
    }
    Ok(())
}

/// Whether the first word is the path of the production bnt binary (`~/.local/share/banto/bin/bnt`, or an absolute path under
/// HOME).
fn is_banto_bin(head: &str, home: Option<&Path>) -> bool {
    head.strip_prefix("~/") == Some(names::BIN_LINK_REL)
        || home.is_some_and(|h| Path::new(head) == h.join(names::BIN_LINK_REL))
}

/// The form of a target's text: no quoting or escapes, only the characters `[A-Za-z0-9._/@,+-]`, starting with `/`, `~/`,
/// a letter or a digit. Instead of listing zsh's expansions (`=cmd`, `~user`, `{a,b}`, glob qualifiers, `^`, `#`, `!`,
/// …), it lets through only characters that never expand.
fn plain_target(raw: &str) -> bool {
    let body = raw.strip_prefix("~/").unwrap_or(raw);
    let head =
        raw.starts_with("~/") || raw.starts_with(|c: char| c == '/' || c.is_ascii_alphanumeric());
    head && body
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._/@,+-".contains(c))
}

/// Whether a target (redirection, mkdir, tar -C) is under the roots it may write.
fn write_target(t: &Expanded, st: &State, ctx: &Ctx) -> Res {
    if t.quoted || !plain_target(&t.raw) {
        return refuse(
            Fix::OutsideRoots,
            format!("the write target {} (only plain path characters)", t.raw),
        );
    }
    if t.glob {
        return refuse(
            Fix::Unreadable,
            format!("a glob in the write target {}", t.text),
        );
    }
    if DEVICES.contains(&t.text.as_str()) {
        return Ok(());
    }
    let relative = !t.text.starts_with('/') && !t.text.starts_with('~');
    if relative && st.cd_seen {
        return refuse(
            Fix::OutsideRoots,
            format!("{} (a relative path after cd)", t.text),
        );
    }
    let Some(p) = pretool::resolve(st.cwd.as_deref(), &t.text, ctx.home) else {
        return refuse(Fix::OutsideRoots, t.text.clone());
    };
    let real = pretool::real_path(&p);
    if ctx.roots.iter().any(|r| pretool::under_root(&real, r, &[])) {
        return Ok(());
    }
    refuse(Fix::OutsideRoots, t.text.clone())
}

/// The arguments without the first word.
struct Args<'a> {
    name: &'a str,
    v: &'a [&'a str],
    glob: &'a [bool],
    /// the words after the replacements (for the target form)
    ex: &'a [Expanded],
}

/// Whether a word starting with `--` matches a refused long argument. Both a name before `=` that starts with a refused
/// name (`--output-x`) and an abbreviation of a refused name (getopt_long's `--outp`, `--out`) are refused, also for tools
/// that take no abbreviations.
fn long_hit(a: &str, refused: &[&str]) -> bool {
    let name = a.split('=').next().unwrap_or_default();
    name.len() > 2
        && name.starts_with("--")
        && refused
            .iter()
            .any(|l| name.starts_with(l) || l.starts_with(name))
}

/// Whether a single-`-` cluster (not `--`) holds any of the letters.
fn short_has(a: &str, letters: &str) -> bool {
    a.len() > 1
        && a.starts_with('-')
        && !a.starts_with("--")
        && a[1..].chars().any(|c| letters.contains(c))
}

impl Args<'_> {
    fn what(&self, a: &str) -> String {
        format!("{} {a}", self.name)
    }

    /// Checks the arguments of a command that has refused arguments: the heads of long arguments and the letters of
    /// single-`-` clusters. A glob before `--` is refused (so that an expanded name cannot act as an argument).
    fn refused(&self, long: &[&str], short: &str) -> Res {
        let mut opts = true;
        for (a, g) in self.v.iter().zip(self.glob) {
            if !opts {
                continue;
            }
            if *a == "--" {
                opts = false;
                continue;
            }
            if *g {
                return refuse(
                    Fix::Unreadable,
                    format!("a glob before -- in {}", self.what(a)),
                );
            }
            if long_hit(a, long) || short_has(a, short) {
                return refuse(Fix::RefusedArg, self.what(a));
            }
        }
        Ok(())
    }

    /// A glob before `--` (for commands with refused arguments, whose arguments are checked apart).
    fn no_glob(&self) -> Res {
        for (a, g) in self.v.iter().zip(self.glob) {
            if *a == "--" {
                break;
            }
            if *g {
                return refuse(
                    Fix::Unreadable,
                    format!("a glob before -- in {}", self.what(a)),
                );
            }
        }
        Ok(())
    }
}

fn banto(a: &Args, ctx: &Ctx) -> Res {
    let Some(sub) = a.v.first() else {
        return Ok(());
    };
    if !BANTO_SUBS.contains(sub) {
        return refuse(Fix::NotListed, a.what(sub));
    }
    if *sub != "slot" {
        return Ok(());
    }
    let mut i = 1;
    while let Some(x) = a.v.get(i) {
        match *x {
            "--" => break,
            "--timeout" => i += 2,
            _ if x.starts_with("--timeout=") => i += 1,
            _ => return refuse(Fix::SlotVerify, a.what(&a.v.join(" "))),
        }
    }
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let body = a.v.get(i + 1..).unwrap_or_default();
    let globbed = a.glob.get(i + 1..).unwrap_or_default().iter().any(|g| *g);
    let got = squash(&body.join(" "));
    if a.v.get(i) != Some(&"--") || globbed || got.is_empty() || got != squash(ctx.verify) {
        return refuse(Fix::SlotVerify, a.what(&a.v.join(" ")));
    }
    Ok(())
}

fn git(a: &Args) -> Res {
    let mut i = 0;
    while let Some(x) = a.v.get(i) {
        match *x {
            "-C" => {
                if a.v.get(i + 1).is_none() || a.glob.get(i + 1) == Some(&true) {
                    return refuse(Fix::Unreadable, a.what("-C"));
                }
                i += 2;
            }
            _ if GIT_PREFIX_FLAGS.contains(x) => i += 1,
            _ if x.starts_with('-') => return refuse(Fix::RefusedArg, a.what(x)),
            _ => break,
        }
    }
    let Some(sub) = a.v.get(i) else {
        return refuse(Fix::NotListed, a.name);
    };
    if !GIT_SUBS.contains(sub) {
        return refuse(Fix::NotListed, a.what(sub));
    }
    let rest = Args {
        name: a.name,
        v: &a.v[i + 1..],
        glob: &a.glob[i + 1..],
        ex: &a.ex[i + 1..],
    };
    rest.no_glob()?;
    let mut opts = true;
    for x in rest.v {
        if *x == "--" {
            opts = false;
            continue;
        }
        let bad = x.starts_with(':')
            || opts
                && (x.starts_with("-c")
                    || x.starts_with("-O")
                    || short_has(x, "o")
                    || long_hit(x, GIT_REFUSED_LONG));
        if bad {
            return refuse(Fix::RefusedArg, a.what(x));
        }
    }
    if *sub == "branch" {
        let mut list = false;
        let mut j = 0;
        while let Some(x) = rest.v.get(j) {
            match *x {
                _ if GIT_BRANCH_FLAGS.contains(x) => list |= *x == "--list",
                _ if GIT_BRANCH_VALUE_FLAGS.contains(x) => j += 1,
                _ if GIT_BRANCH_VALUE_FLAGS
                    .iter()
                    .any(|f| x.strip_prefix(f).is_some_and(|r| r.starts_with('='))) => {}
                _ if list && !x.starts_with('-') => {}
                _ => return refuse(Fix::RefusedArg, format!("git branch {x}")),
            }
            j += 1;
        }
    }
    Ok(())
}

/// Whether the value of `-R` or `--repo` is `owner/repo` or `github.com/owner/repo`.
fn repo_ok(v: &str) -> bool {
    let v = v.strip_prefix("github.com/").unwrap_or(v);
    let parts: Vec<&str> = v.split('/').collect();
    parts.len() == 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
        })
}

fn gh(a: &Args) -> Res {
    a.no_glob()?;
    let mut i = 0;
    while let Some(x) = a.v.get(i) {
        let bad = long_hit(x, GH_REFUSED_LONG)
            || short_has(x, GH_REFUSED_SHORT)
            || x.starts_with("-w")
            || (x.starts_with("-R") && x.len() > 2)
            || (x.contains("://") && !x.starts_with("https://github.com/"));
        if bad {
            return refuse(Fix::RefusedArg, a.what(x));
        }
        if *x == "-R" || *x == "--repo" {
            if !a.v.get(i + 1).is_some_and(|v| repo_ok(v)) {
                return refuse(Fix::RefusedArg, a.what(x));
            }
            i += 1;
        } else if let Some(v) = x.strip_prefix("--repo=")
            && !repo_ok(v)
        {
            return refuse(Fix::RefusedArg, a.what(x));
        }
        i += 1;
    }
    let (Some(group), verb) = (a.v.first(), a.v.get(1)) else {
        return refuse(Fix::NotListed, a.name);
    };
    let ok = match *group {
        "search" => true,
        "api" => verb.is_some_and(|p| *p != "graphql"),
        g => GH_SUBS
            .iter()
            .any(|(n, vs)| *n == g && verb.is_some_and(|v| vs.contains(v))),
    };
    if ok {
        return Ok(());
    }
    let what = match verb {
        Some(v) => format!("gh {group} {v}"),
        None => format!("gh {group}"),
    };
    let fix = if *group == "api" {
        Fix::RefusedArg
    } else {
        Fix::NotListed
    };
    refuse(fix, what)
}

fn uniq(a: &Args) -> Res {
    a.no_glob()?;
    let mut pos = 0;
    let mut i = 0;
    while let Some(x) = a.v.get(i) {
        match *x {
            "-f" | "-s" => i += 1,
            _ if x.starts_with('-') && x.len() > 1 => {}
            _ => pos += 1,
        }
        i += 1;
    }
    if pos > 1 {
        return refuse(Fix::RefusedArg, a.what("<input> <output>"));
    }
    Ok(())
}

fn find(a: &Args) -> Res {
    a.no_glob()?;
    match a.v.iter().find(|x| FIND_REFUSED.contains(x)) {
        Some(x) => refuse(Fix::RefusedArg, a.what(x)),
        None => Ok(()),
    }
}

fn sed(a: &Args) -> Res {
    let mut quiet = false;
    let mut script: Option<&str> = None;
    let mut opts = true;
    for (x, g) in a.v.iter().zip(a.glob) {
        if opts && *x == "--" {
            opts = false;
            continue;
        }
        if opts && *g {
            return refuse(
                Fix::Unreadable,
                format!("a glob before -- in {}", a.what(x)),
            );
        }
        match *x {
            "-n" | "--quiet" | "--silent" if opts => quiet = true,
            _ if opts && x.starts_with('-') && x.len() > 1 => {
                return refuse(Fix::RefusedArg, a.what(x));
            }
            _ if script.is_none() => script = Some(x),
            _ => {}
        }
    }
    if !quiet {
        return refuse(Fix::RefusedArg, "sed without -n");
    }
    match script {
        Some(s) if sed_prints(s) => Ok(()),
        Some(s) => refuse(Fix::RefusedArg, format!("sed -n '{s}'")),
        None => refuse(Fix::RefusedArg, "sed -n with no script"),
    }
}

/// Whether the expression of `sed -n` is a list of `<address>[,<address>]p` separated by `;` (an address is a number,
/// `$` or `/re/`).
fn sed_prints(s: &str) -> bool {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let ws = |i: &mut usize| {
        while c.get(*i).is_some_and(|x| *x == ' ') {
            *i += 1;
        }
    };
    let addr = |i: &mut usize| -> bool {
        match c.get(*i) {
            Some('$') => {
                *i += 1;
                true
            }
            Some(d) if d.is_ascii_digit() => {
                while c.get(*i).is_some_and(char::is_ascii_digit) {
                    *i += 1;
                }
                true
            }
            Some('/') => {
                *i += 1;
                loop {
                    match c.get(*i) {
                        None | Some('\n') => return false,
                        Some('\\') => *i += 2,
                        Some('/') => {
                            *i += 1;
                            return true;
                        }
                        Some(_) => *i += 1,
                    }
                }
            }
            _ => false,
        }
    };
    loop {
        ws(&mut i);
        if !addr(&mut i) {
            return false;
        }
        if c.get(i) == Some(&',') {
            i += 1;
            if !addr(&mut i) {
                return false;
            }
        }
        if c.get(i) != Some(&'p') {
            return false;
        }
        i += 1;
        ws(&mut i);
        match c.get(i) {
            None => return true,
            Some(';') => {
                i += 1;
                ws(&mut i);
                if i >= c.len() {
                    return true;
                }
            }
            Some(_) => return false,
        }
    }
}

fn tar(a: &Args, st: &State, ctx: &Ctx) -> Res {
    let mut letters = String::new();
    let mut dir: Option<usize> = None;
    let mut i = 0;
    while let Some(x) = a.v.get(i) {
        if a.glob[i] {
            return refuse(Fix::Unreadable, format!("a glob in {}", a.what(x)));
        }
        match *x {
            "-C" => {
                let Some(d) = a.v.get(i + 1) else {
                    return refuse(Fix::RefusedArg, a.what(x));
                };
                if a.glob[i + 1] {
                    return refuse(Fix::Unreadable, format!("a glob in {}", a.what(d)));
                }
                if dir.replace(i + 1).is_some() {
                    return refuse(Fix::RefusedArg, "tar with more than one -C");
                }
                i += 1;
            }
            "--list" => letters.push('t'),
            "--extract" => letters.push('x'),
            _ if x.starts_with("--") => {
                let ok = TAR_LONG.iter().any(|l| {
                    if l.ends_with('=') {
                        x.starts_with(l)
                    } else {
                        x == l
                    }
                });
                if !ok {
                    return refuse(Fix::RefusedArg, a.what(x));
                }
            }
            _ if x.starts_with('-') => letters.push_str(&x[1..]),
            _ if i == 0 => letters.push_str(x),
            _ => {}
        }
        i += 1;
    }
    if let Some(l) = letters.chars().find(|l| TAR_REFUSED_SHORT.contains(*l)) {
        return refuse(Fix::RefusedArg, a.what(&format!("-{l}")));
    }
    if letters.contains('x') {
        let Some(d) = dir else {
            return refuse(Fix::RefusedArg, "tar -x without -C");
        };
        return write_target(&a.ex[d], st, ctx);
    }
    if letters.contains('t') {
        return Ok(());
    }
    refuse(
        Fix::RefusedArg,
        a.what(a.v.first().copied().unwrap_or_default()),
    )
}

fn cd(a: &Args, st: &mut State, ctx: &Ctx) -> Res {
    st.cd_seen = true;
    st.cwd = match a.v {
        [] => ctx.home.map(pretool::normalize),
        [t] if !t.starts_with('-') => {
            if a.glob[0] {
                return refuse(Fix::Unreadable, a.what(t));
            }
            pretool::resolve(st.cwd.as_deref(), t, ctx.home)
        }
        _ => None,
    };
    Ok(())
}

/// `mkdir -p <literal paths under the roots it may write>…`
fn mkdir(a: &Args, st: &State, ctx: &Ctx) -> Res {
    if !a.v.contains(&"-p") {
        return refuse(Fix::RefusedArg, "mkdir without -p");
    }
    let mut any = false;
    for (k, x) in a.v.iter().enumerate() {
        if *x == "-p" {
            continue;
        }
        if x.starts_with('-') {
            return refuse(Fix::RefusedArg, a.what(x));
        }
        any = true;
        write_target(&a.ex[k], st, ctx)?;
    }
    if !any {
        return refuse(Fix::RefusedArg, "mkdir -p with no path");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test cases: 42 counted cases (their expected results checked again by hand) and the forms of the test policy.
    #[test]
    fn allowlist_table() {
        let home = PathBuf::from("/h");
        let r = "/bnt-test-root/jobs/r1";
        let wt = format!("{r}/wt/t1");
        let sp = format!(
            "{}/proj/sess/scratchpad",
            pretool::scratch_roots()[0].display()
        );
        let roots = [
            PathBuf::from(format!("{r}/reports")),
            PathBuf::from(&wt),
            pretool::scratch_roots()[0].clone(),
        ];
        let v = "mise run test-changed";
        let v40 =
            format!("test -s {r}/reports/review.md && grep -q '^## 結論' {r}/reports/review.md");
        let rows: Vec<(String, &str, bool)> = vec![
            // allow
            ("cd ~/src/github.com/example/app && sed -n 1053,1110p src/flow.rs".into(), v, true),
            ("cd ~/src/github.com/example/web && git show origin/main:CLAUDE.md | cat -n".into(), v, true),
            (r"grep -n 'R6\|accountInfo' research-sdk.md | cut -c1-400".into(), v, true),
            ("~/.local/share/banto/bin/bnt queue list --all --json | head -c 20000; date".into(), v, true),
            (r#"gh api repos/o/r/readme -H "Accept: application/vnd.github.raw" 2>&1 | head -250"#.into(), v, true),
            (format!("wc -l {r}/reports/plan/*.md"), v, true),
            ("git -C ~/src/github.com/example/app log --oneline -3".into(), v, true),
            ("cd ~/src/github.com/example/app; git grep -n 'fn launch' origin/main -- src | head".into(), v, true),
            (format!("bnt slot -- {v} > {r}/reports/x.worker-verify.log 2>&1; bnt report --verify-log {r}/reports/x.worker-verify.log"), v, true),
            (format!("S={sp}; cat $S/a.md | head"), v, true),
            ("R=/home/user/src/github.com/example/app; git -C $R show origin/main:src/launch.rs".into(), v, true),
            (r#"~/.local/share/banto/bin/bnt inbox; echo "rc=$?""#.into(), v, true),
            ("git show origin/main:src/workers.rs | sed -n '405,420p;471,520p'".into(), v, true),
            ("sed -n '/^### M1/,/^### M5/p' review.md".into(), v, true),
            ("git --no-optional-locks show 20d2218:CLAUDE.md | nl -ba | sed -n 20,125p".into(), v, true),
            ("~/.local/share/banto/bin/bnt inbox".into(), v, true),
            ("gh api repos/o/r/readme --jq .content | base64 -d | head -50".into(), v, true),
            ("which rg".into(), v, true),
            (format!("mkdir -p {r}/reports/sdk && ls {r}/reports/sdk"), v, true),
            (format!(r#"R={r}/reports/review.md; bnt slot -- "test -s $R && grep -q '^## 結論' $R""#), &v40, true),
            // deny
            ("X=/etc; cat a > $X/p".into(), v, false),
            ("S=$(pwd); cat $S/a".into(), v, false),
            ("sed -n '1p;w /tmp/x' a".into(), v, false),
            (r#"sqlite3 -readonly x.db "select writefile('/tmp/a','x')""#.into(), v, false),
            ("mkdir -p ~/src/x".into(), v, false),
            (format!("python3 -I {sp}/edit1.py"), v, false),
            ("for m in 102 104; do ~/.local/share/banto/bin/bnt show $m | head -30; done".into(), v, false),
            ("S(){ git show origin/main:$1; }; S src/workercmd.rs | sed -n 119,311p".into(), v, false),
            (r#"echo "$(stat -f '%Sm' a.md)""#.into(), v, false),
            (r#"sed -n 540,720p guide.rs | awk '{print NR+539": "$0}'"#.into(), v, false),
            ("grep -l 'ctrl+u' */*.jsonl | xargs ls -la".into(), v, false),
            (r#"command grep -n "x" a.ts | head -15"#.into(), v, false),
            ("sed -i '' 's/a/b/' plan.md".into(), v, false),
            ("hc --help 2>&1 | head -70".into(), v, false),
            ("git fetch -q && git log --oneline -1 origin/main".into(), v, false),
            (format!("gh api repos/o/r/tarball/abc > {r}/work/orca.tgz && tar -xzf {r}/work/orca.tgz -C {r}/work/src"), v, false),
            ("find . -path ./*/wt -prune -o -type f -print | head".into(), v, false),
            (format!("cp a.md {sp}/a.orig"), v, false),
            ("curl -s https://example.com/x.html | head".into(), v, false),
            (format!(r#"R={r}/reports/review.md; bnt slot -- "test -s $R && grep -q '^## 結論' $R""#), v, false),
            ("gh api -X POST repos/o/r/issues".into(), v, false),
            (r"find . -name '*.md' -exec rm {} \;".into(), v, false),
            // recommended examples not above
            (format!("S={sp}; cat $S/a | head > $S/b.txt"), v, true),
            ("cat $UNDEF/a".into(), v, false),
            ("rm a; echo $?".into(), v, false),
            ("echo $1".into(), v, false),
            ("sed -n '/a/,/b/w out' a".into(), v, false),
            ("git --no-optional-locks -c core.pager=x log".into(), v, false),
            ("bnt start --kind repo x y".into(), v, false),
            ("bnt finish 終了".into(), v, false),
            (r#"sqlite3 banto.db "select 1""#.into(), v, false),
            (r#"sqlite3 -readonly x.db ".shell rm a""#.into(), v, false),
            ("base64 -d -o out.txt in".into(), v, false),
            // the forms of the test policy
            ("cat \"$HOME\"/x $VAR".into(), v, false),
            ("sh -c 'cat a'".into(), v, false),
            ("cat 'a".into(), v, false),
            ("cat <<EOF\n$X\nEOF".into(), v, false),
            ("cat <<'EOF'\n$X\nEOF".into(), v, true),
            ("git -c alias.x=y log".into(), v, false),
            ("rg --pre cat foo src".into(), v, false),
            ("rg foo src | head".into(), v, true),
            ("echo x > /h/.zshrc".into(), v, false),
            ("cat a &&".into(), v, false),
            ("cat a &".into(), v, false),
            // a redirection that overrides zsh's noclobber, a second -C of tar
            ("echo x >! /h/.zshrc".into(), v, false),
            ("echo x >>! /h/.zshrc".into(), v, false),
            (format!("tar -xf {r}/reports/a.tar -C /h/.ssh -C inner"), v, false),
            (format!("tar -xf {r}/reports/a.tar -C /h/.ssh --directory=inner"), v, false),
            (format!("tar -xf {r}/reports/a.tar -C {r}/reports/x"), v, true),
            // aliases and abbreviations of long arguments
            (format!("tar -xf {r}/reports/a.tar -C {r}/reports/x --cd /h/.ssh"), v, false),
            (format!("tar -xf {r}/reports/a.tar -C {r}/reports/x --direc=/h/.ssh"), v, false),
            (format!("tar -xf {r}/reports/a.tar --use-compress=sh -C {r}/reports/x"), v, false),
            (format!("tar --extract --file={r}/reports/a.tar --strip-components=1 -C {r}/reports/x"), v, true),
            ("sort --outp=/h/.zshrc a".into(), v, false),
            ("sort --out /h/.zshrc a".into(), v, false),
            ("base64 -d --out=/h/.zshrc a".into(), v, false),
            ("file --comp -m x".into(), v, false),
            ("git diff --outp=/h/x".into(), v, false),
            ("sort -n --reverse a".into(), v, true),
            ("ls {a,--pre=x}".into(), v, true),
            ("rg foo {a,--pre=x}".into(), v, false),
            // what follows bnt slot is not the VERIFY
            ("bnt slot -- cargo test".into(), v, false),
            (format!("/h/{} slot --timeout 60 -- {v}", names::BIN_LINK_REL), v, true),
            // assignments are not folded after a pipe or a condition (a real shell would not set the value)
            (format!("test -e x && R={r}/reports/a; echo x > $R/b"), v, false),
            (format!("R={r}/reports/a | echo x > $R/b"), v, false),
            ("PATH=/tmp/x; rg foo".into(), v, false),
            ("FOO=1 cat a".into(), v, false),
            // a relative target after cd is not read (a failed cd still runs the rest)
            (format!("cd {r}/reports/nope; echo x > a"), v, false),
            (format!("cd /tmp; echo x > {r}/reports/a"), v, true),
            ("cd /tmp && echo x > a".into(), v, false),
            // `$'…'` and `$"…"` are text, not variables
            (format!("cd /h/src/repo; AGENTS={r}/reports/a; echo x > $'AGENTS'.md"), v, false),
            (format!(r#"cd /h/src/repo; README={r}/reports/a; echo x > $"README".md"#), v, false),
            (format!(r#"cd /h/src/repo; AGENTS={r}/reports/a; echo x > "$"'AGENTS'.md"#), v, false),
            (format!(r#"cd /h/src/repo; AGENTS={r}/reports/a; echo x > "$"AGENTS.md"#), v, false),
            (format!(r"cd /h/src/repo; AGENTS={r}/reports/a; echo x > $\AGENTS.md"), v, false),
            (format!(r#"cd /h/src/repo; AGENTS={r}/reports/a; echo x > $AG"ENTS".md"#), v, false),
            (format!(r#"cd /h/src/repo; AGENTS={r}/reports/a; echo x > "$AG"ENTS.md"#), v, false),
            (format!(r#"AGENTS={r}/reports/a; echo x > "$AGENTS".md"#), v, false),
            // zsh modifiers, subscripts and prefixes (only fixed characters may follow the name)
            (format!("A={r}/reports/a; echo x > $A:h:h/evil"), v, false),
            (format!(r#"A={r}/reports/a; echo x > "$A:h:h/evil""#), v, false),
            (format!("A={r}/reports/a; echo x > $A:s/reports/wt/"), v, false),
            (format!("A={r}/reports/a; echo x > ${{A:h}}/x"), v, false),
            (format!("A={r}/reports/a; echo x > $~A/x"), v, false),
            (format!("A={r}/reports/a; echo x > $=A/x"), v, false),
            (format!("A={r}/reports/a; echo x > ${{#A}}/x"), v, false),
            (format!("A={r}/reports/a; echo x > $A/x"), v, true),
            (format!("A={r}/reports/a; echo x > $A.md"), v, true),
            (format!(r#"A={r}/reports/a; echo x > "$A"/x"#), v, false),
            (format!("A={r}/reports/a; echo x > ${{A}}x"), v, true),
            // the form of a target's text: only characters that never expand; one case per row of zsh's expansion table
            ("echo x > =bnt".into(), v, false),
            ("echo x &> =git".into(), v, false),
            ("echo x > ~root/a".into(), v, false),
            ("mkdir -p =x".into(), v, false),
            (format!("tar -xf {r}/reports/a.tar -C =x"), v, false),
            ("echo x > =(ls)".into(), v, false),
            (format!("echo x > {r}/reports/*(N)"), v, false),
            (format!("echo x > {r}/reports/^a"), v, false),
            (format!("echo x > {r}/reports/a#"), v, false),
            (format!("echo x > {r}/reports/a~b"), v, false),
            (format!("echo x > {r}/reports/!!"), v, false),
            (format!("A={r}/reports/a; echo x > $^A/x"), v, false),
            ("echo x > ~+/a".into(), v, false),
            ("echo x > ~-/a".into(), v, false),
            (format!("echo x > {r}/reports/{{a,b}}"), v, false),
            (format!("echo x > {r}/reports/a:b"), v, false),
            (format!("echo x > {r}/reports/a[1]"), v, false),
            ("echo x > -a".into(), v, false),
            ("echo x > ./a".into(), v, false),
            (r"echo x > \=bnt".into(), v, false),
            (format!("echo x > '{r}/reports/a.txt'"), v, false),
            (format!("echo x 3> {r}/reports/=x"), v, false),
            ("cat <> =x".into(), v, false),
            (format!("mkdir -p {r}/reports/=x"), v, false),
            // contrasting allows (they fit the target form and are under the roots)
            (format!("echo x > {r}/reports/a.txt"), v, true),
            (format!("echo x > {sp}/b-1.log"), v, true),
            ("echo x > /dev/null".into(), v, true),
            (format!("mkdir -p {r}/reports/sdk"), v, true),
            (format!("echo x >| {r}/reports/a.txt"), v, true),
            (format!("echo x 3> {r}/reports/a.txt"), v, true),
            (format!("cat <> {r}/reports/a.txt"), v, true),
            (format!("echo x > {r}/reports/a@b,c+d-e.txt"), v, true),
            (format!("echo x > {r}/reports/a_b.txt && mkdir -p {sp}/my_dir"), v, true),
            ("echo x > t1/a.txt".into(), v, true),
            // expanding arguments of a read-only command passes
            ("cat =git | head".into(), v, true),
            ("ls ~root".into(), v, true),
            // sqlite3 is not in the table (the second argument of edit() would run)
            (r#"sqlite3 -readonly x.db "select 1""#.into(), v, false),
            (r#"sqlite3 -readonly ~/.local/state/banto/banto.db ".schema message""#.into(), v, false),
        ];
        for (cmd, verify, allow) in rows {
            let ctx = Ctx {
                cwd: Some(Path::new(&wt)),
                home: Some(&home),
                roots: &roots,
                verify,
            };
            let got = check(&cmd, &ctx);
            assert_eq!(got.is_none(), allow, "{cmd}: {got:?}");
        }
    }
}
