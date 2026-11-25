//! The paths an `apply_patch` call of Codex writes. Codex edits files with `apply_patch`, and its PreToolUse input has
//! the whole patch text in `tool_input.command`; a file the patch adds, updates, deletes or moves to is named on a line
//! of its own.

/// The heads of the patch lines that name a path the patch writes.
const HEADS: &[&str] = &[
    "*** Add File: ",
    "*** Update File: ",
    "*** Delete File: ",
    "*** Move to: ",
];

/// The paths the patch writes, as written (relative ones are relative to the session's cwd), in order.
pub fn targets(patch: &str) -> Vec<String> {
    patch
        .lines()
        .filter_map(|l| HEADS.iter().find_map(|h| l.strip_prefix(h)))
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_every_added_updated_deleted_and_moved_path() {
        let patch = "*** Begin Patch\n*** Add File: notes/a.md\n+hello\n*** Update File: /w/src/b.rs\n*** Move to: /elsewhere/c.rs\n@@\n-x\n+y\n*** Delete File: old.txt\n*** End Patch\n";
        assert_eq!(
            targets(patch),
            vec!["notes/a.md", "/w/src/b.rs", "/elsewhere/c.rs", "old.txt"]
        );
        // a body line that only looks like a head (it starts with + or -) names nothing
        assert_eq!(
            targets("*** Begin Patch\n*** Update File: a\n+*** Add File: /x\n*** End Patch\n"),
            vec!["a"]
        );
    }
}
