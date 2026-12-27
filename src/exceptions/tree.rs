//! Reads a change from git: the changed files on both sides, and every cloud file of both trees when one changed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use crate::error::{Code, Fail, Res};
use crate::ext::git;
use crate::ext::proc::{Stop, git_timeout, wait_limited};

/// The content of a file.
type Text = Arc<str>;

/// The files of one tree: path and content.
pub(super) type Files = BTreeMap<String, Text>;

/// A changed file; a side is None when the file is not there.
pub(super) struct Changed {
    pub path: String,
    pub old: Option<Text>,
    pub new: Option<Text>,
}

pub(super) struct Change {
    /// A renamed file is two entries: one removed and one added.
    pub files: Vec<Changed>,
    /// Every cloud file before and after (None when the change touches none).
    pub cloud: Option<(Files, Files)>,
}

/// The mode of a submodule: its ID names a commit of another repository, not a file.
const SUBMODULE: &str = "160000";

pub(super) fn read(dir: &Path, base: &str, head: &str) -> Res<Change> {
    let base = commit(dir, base)?;
    let head = commit(dir, head)?;
    let base = git::git_ok(dir, &["merge-base", &base, &head], "merge-base")?
        .stdout
        .trim()
        .to_string();
    let args = ["diff-tree", "-r", "-z", "--no-renames", &base, &head];
    let diff = git::git_ok(dir, &args, "diff-tree")?.stdout;
    let mut changed = Vec::new();
    let mut fields = diff.split_terminator('\0');
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        let m: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, old, new, _status] = m[..] else {
            return Err(unexpected("diff-tree"));
        };
        changed.push((path, blob_id(old_mode, old), blob_id(new_mode, new)));
    }
    let trees = if changed.iter().any(|(p, ..)| super::cloud::applies(p)) {
        Some((cloud_files(dir, &base)?, cloud_files(dir, &head)?))
    } else {
        None
    };
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    ids.extend(changed.iter().flat_map(|(_, a, b)| [*a, *b]).flatten());
    if let Some((a, b)) = &trees {
        ids.extend(a.iter().chain(b).map(|(_, id)| id.as_str()));
    }
    let texts = blobs(dir, &ids)?;
    let text = |id: &str| texts.get(id).cloned().ok_or_else(|| unexpected("cat-file"));
    let side = |files: &[(String, String)]| -> Res<Files> {
        files
            .iter()
            .map(|(p, id)| Ok((p.clone(), text(id)?)))
            .collect()
    };
    Ok(Change {
        files: changed
            .iter()
            .map(|(path, old, new)| {
                Ok(Changed {
                    path: (*path).to_string(),
                    old: old.map(text).transpose()?,
                    new: new.map(text).transpose()?,
                })
            })
            .collect::<Res<_>>()?,
        cloud: match &trees {
            Some((a, b)) => Some((side(a)?, side(b)?)),
            None => None,
        },
    })
}

fn commit(dir: &Path, name: &str) -> Res<String> {
    git::rev(dir, name)?.ok_or_else(|| {
        Fail::new(
            Code::External,
            format!("git knows no commit {name}"),
            "fetch the commit, then run the same command again",
        )
    })
}

fn unexpected(what: &str) -> Fail {
    Fail::new(
        Code::External,
        format!("cannot read the output of git {what}"),
        "check the repository with git fsck, then run the same command again",
    )
}

/// None for a side without the file (the ID is all zeros) and for a submodule.
fn blob_id<'a>(mode: &str, id: &'a str) -> Option<&'a str> {
    (mode != SUBMODULE && id.bytes().any(|b| b != b'0')).then_some(id)
}

/// The path and blob ID of every cloud file of a commit.
fn cloud_files(dir: &Path, commit: &str) -> Res<Vec<(String, String)>> {
    let args = ["ls-tree", "-r", "-z", "--full-tree", commit];
    let list = git::git_ok(dir, &args, "ls-tree")?.stdout;
    let mut out = Vec::new();
    for line in list.split_terminator('\0') {
        let (meta, path) = line.split_once('\t').ok_or_else(|| unexpected("ls-tree"))?;
        let m: Vec<&str> = meta.split(' ').collect();
        let [mode, _type, id] = m[..] else {
            return Err(unexpected("ls-tree"));
        };
        if super::cloud::applies(path) && mode != SUBMODULE {
            out.push((path.to_string(), id.to_string()));
        }
    }
    Ok(out)
}

/// The contents of `ids`, read with one git process. Bytes that are not UTF-8 are replaced.
fn blobs(dir: &Path, ids: &BTreeSet<&str>) -> Res<HashMap<String, Text>> {
    let mut cmd = Command::new("git");
    crate::sys::new_session(&mut cmd);
    let mut child = cmd
        .arg("-C")
        .arg(dir)
        .args(["cat-file", "--batch"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let list: String = ids.iter().flat_map(|id| [id, "\n"]).collect();
    if let Some(mut stdin) = child.stdin.take() {
        // on its own thread: git answers while it still reads, and both pipes could fill up. When git ends early the
        // write fails, and the missing answers are the error.
        std::thread::spawn(move || stdin.write_all(list.as_bytes()));
    }
    let ended = wait_limited(&mut child, git_timeout(), Stop::Tree, usize::MAX)?
        .filter(|e| e.status.success())
        .ok_or_else(|| {
            Fail::new(
                Code::External,
                "git cat-file failed or did not end in time",
                "check the repository with git fsck, then run the same command again",
            )
        })?;
    let mut out = HashMap::new();
    let mut rest = &ended.stdout[..];
    // each answer is "<id> blob <size>\n<content>\n"
    while let Some(end) = rest.iter().position(|&b| b == b'\n') {
        let head = String::from_utf8_lossy(&rest[..end]);
        let h: Vec<&str> = head.split(' ').collect();
        let [id, "blob", size] = h[..] else {
            return Err(unexpected("cat-file"));
        };
        let size: usize = size.parse().map_err(|_| unexpected("cat-file"))?;
        let content = rest
            .get(end + 1..end + 1 + size)
            .ok_or_else(|| unexpected("cat-file"))?;
        out.insert(id.to_string(), String::from_utf8_lossy(content).into());
        rest = rest.get(end + size + 2..).unwrap_or_default();
    }
    Ok(out)
}
