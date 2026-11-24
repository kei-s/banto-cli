//! The free space check: below the threshold, exit 11 before anything is written.
//!
//! - Before a ledger write ([`crate::ledger::Ledger::write_quiet`]) and before a new ledger is made, statvfs reads the
//!   free space of the file system of the state root. Below the threshold nothing is written and the exit is 11, which
//!   leaves room for the WAL and its checkpoint.
//! - Reading commands (status, show, whoami, the inbox listing) are not stopped; inbox still prints when it cannot write
//!   the read mark.
//! - The threshold is [`crate::config::Config::min_free_mb`] (`BANTO_MIN_FREE_MB` > `[limits] min_free_mb` > 100).
//!   Tests set the variable very high.
//! - If statvfs fails, nothing is stopped: this check is the last guard, and a really full disk still fails with
//!   SQLITE_FULL or ENOSPC, which also map to exit 11.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::OnceLock;

use crate::config::Config;
use crate::env::Env;

use crate::error::{Code, Fail, Res};
use crate::names::BIN;

const MB: u64 = 1024 * 1024;

/// The threshold in bytes. It is called on every write, so the environment and the config are read once per process
/// (neither changes while it runs).
pub fn min_free_bytes() -> u64 {
    static MB_NEEDED: OnceLock<u64> = OnceLock::new();
    MB_NEEDED
        .get_or_init(|| {
            let env = Env::from_process();
            Config::load(&env).min_free_mb(&env)
        })
        .saturating_mul(MB)
}

/// The free space for ordinary users on the file system of `path` (or its nearest existing parent), in bytes.
pub fn free_bytes(path: &Path) -> Option<u64> {
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    let c = CString::new(p.as_os_str().as_bytes()).ok()?;
    // SAFETY: c is NUL-terminated and st is the area statvfs writes; it is read only on success.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)] // the types of f_bavail and f_frsize differ between systems
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

pub fn check(root: &Path) -> Res<()> {
    let need = min_free_bytes();
    let Some(free) = free_bytes(root) else {
        return Ok(());
    };
    if free >= need {
        return Ok(());
    }
    Err(Fail::new(
        Code::Full,
        format!(
            "free space under the state root ({}) is {} MB, below the {} MB writes need (nothing was written)",
            root.display(),
            free / MB,
            need / MB
        ),
        format!(
            "free up space, then run the same command again (remove unneeded worktree targets and old releases. {BIN} status and show still work)"
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_bytes_of_missing_path_uses_parent() {
        let p = std::env::temp_dir().join("bnt-space-no-such-dir/a/b");
        assert!(free_bytes(&p).is_some_and(|n| n > 0));
    }
}
