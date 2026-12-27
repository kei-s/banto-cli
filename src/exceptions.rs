//! What the content of a change asks a person about: more rights, data that goes away, cost and locks ([`hits`]).
//!
//! Files are read by their form (YAML, HCL, JSON), not matched as text, and the state before (the merge-base) is
//! compared with the state after (the head). A file that cannot be read is a hit, never silence.
//!
//! Not seen without a plan of the cloud tool: rights inside a module, `count` set to 0, a change that forces a new
//! resource.

mod cloud;
mod cost;
mod hcl_value;
mod migration;
mod policy;
mod settings;
mod tree;
mod workflow;
mod yaml;

use std::path::Path;

use crate::error::Res;

/// Why a person is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Someone or something may do more than before.
    Permission,
    /// Data or resources go away, or may go away from now on.
    DataLoss,
    /// It costs money while nobody uses it.
    Cost,
    /// A lock that nobody can lift before a date.
    Lock,
}

/// One exception that the change hits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub kind: Kind,
    pub path: String,
    pub reason: String,
}

impl Hit {
    fn new(kind: Kind, path: &str, reason: &str) -> Hit {
        Hit {
            kind,
            path: path.to_string(),
            // the text of a change is outside text: one line, cut at the limit
            reason: crate::external::inline(reason),
        }
    }

    fn cannot_read(path: &str) -> Hit {
        Hit::new(Kind::Permission, path, "cannot read")
    }
}

/// Who can see and write the repository on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Private and owned by the user: writes to issues and pull requests are not counted, the user can undo them.
    OwnPrivate,
    /// Anything else, also when it is not known.
    Other,
}

/// Which work the Claude Code settings in the repository apply to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsScope {
    /// The home settings repository (`~/.claude`): its `settings.json` applies to all work.
    Home,
    /// Any other repository: `.claude/settings.json` applies to the work in it.
    Repository,
}

/// What the change itself does not show about its repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repository {
    pub visibility: Visibility,
    pub settings: SettingsScope,
}

/// A larger file is not parsed (it counts as "cannot read").
const MAX_FILE: usize = 1 << 20;

/// The exceptions that the change from the merge-base of `base` and `head` to `head` hits, read from the git
/// repository `dir`. An error means git failed, so nothing is known about the change.
pub fn hits(dir: &Path, base: &str, head: &str, repository: Repository) -> Res<Vec<Hit>> {
    let change = tree::read(dir, base, head)?;
    let mut out = Vec::new();
    for f in &change.files {
        let (old, new) = (f.old.as_deref(), f.new.as_deref());
        if workflow::applies(&f.path) {
            out.extend(workflow::hits(&f.path, old, new, repository.visibility));
        }
        if settings::applies(&f.path, repository.settings) {
            out.extend(settings::hits(&f.path, old, new, repository.settings));
        }
        out.extend(migration::hits(&f.path, old, new));
    }
    if let Some((old, new)) = &change.cloud {
        out.extend(cloud::hits(old, new));
    }
    Ok(out)
}
