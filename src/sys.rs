//! Thin OS helpers shared by several modules: whether a pid or a process group is alive, a file's mtime, where an
//! outside tool (ps) is, and the flock files under `locks/` (open, try, retry, and remove when nobody holds it).

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::error::Res;

/// Whether `kill(target, 0)` reaches someone. EPERM means "there but not ours to signal", so it counts as alive.
fn signal0(target: libc::pid_t) -> bool {
    // SAFETY: signal 0 sends nothing; it only checks existence and permission
    if unsafe { libc::kill(target, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether the process `pid` is alive. 0, negative pids (process groups) and pids past `pid_t` are false
pub fn pid_alive(pid: i64) -> bool {
    match libc::pid_t::try_from(pid) {
        Ok(p) if p > 0 => signal0(p),
        _ => false,
    }
}

/// Whether anyone is still left in the process group `pgid` (a child started in its own session)
pub fn group_alive(pgid: u32) -> bool {
    match libc::pid_t::try_from(pgid) {
        Ok(p) if p > 0 => signal0(-p),
        _ => false,
    }
}

/// A file's modification time (epoch ms). None when it is missing or unreadable
pub fn mtime_ms(p: &Path) -> Option<i64> {
    let t = fs::metadata(p).ok()?.modified().ok()?;
    let d = t.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(d.as_millis()).ok()
}

/// Opens (creating the folder and the file, never truncating) a lock file for flock
pub fn open_lock(p: &Path) -> Res<File> {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    Ok(File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(p)?)
}

/// Tries the flock once. true when taken, false when someone else holds it
pub fn try_lock(f: &File) -> Res<bool> {
    match f.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Retries [`try_lock`] every `gap` until `max` has passed (`on_wait` runs after each miss). true when taken
pub fn try_lock_until(
    f: &File,
    max: Duration,
    gap: Duration,
    mut on_wait: impl FnMut(),
) -> Res<bool> {
    let start = Instant::now();
    loop {
        if try_lock(f)? {
            return Ok(true);
        }
        on_wait();
        if start.elapsed() >= max {
            return Ok(false);
        }
        std::thread::sleep(gap);
    }
}

/// Removes a lock file only when nobody holds it. Returns true when it was removed (or was already gone).
///
/// The safe condition: we take the flock with a non-blocking try first and unlink while holding it. A holder
/// (a running verify child, a delivery, a waiting `bnt wait`) makes the try fail, so its file is kept. Someone
/// who opened the path just before the unlink and locks after it holds a lock on the unlinked inode; that is
/// only safe for locks whose takers are all gone for good, so callers remove only the locks of a job (and
/// its tasks and terminals) that has been cleaned up, after which nothing takes them again.
pub fn remove_lock_if_free(p: &Path) -> Res<bool> {
    let f = match File::options().write(true).read(true).open(p) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e.into()),
    };
    if !try_lock(&f)? {
        return Ok(false);
    }
    match fs::remove_file(p) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

/// Where outside tools (ps) are looked for first, in this order, then PATH. Not a config key (no way to swap the tools'
/// place by config).
const TOOL_DIRS: &[&str] = &["/bin", "/usr/bin"];

/// Where the outside tool `name` is: `/bin/<name>`, `/usr/bin/<name>`, then `<name>` on PATH (absolute entries only). None
/// when none has it (the caller treats it as "no tool", and doctor shows NG).
pub fn tool_path(name: &str) -> Option<PathBuf> {
    let cands: Vec<PathBuf> = TOOL_DIRS.iter().map(|d| Path::new(d).join(name)).collect();
    find_tool(name, &cands, std::env::var_os("PATH").as_deref())
}

/// The body of [`tool_path`] (gets the candidates and PATH as arguments).
fn find_tool(name: &str, cands: &[PathBuf], path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let on_path = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name));
    cands
        .iter()
        .cloned()
        .chain(on_path)
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// The Command that starts the outside tool `name` (None when not found).
pub fn tool(name: &str) -> Option<Command> {
    tool_path(name).map(Command::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn find_tool_falls_back_to_path_then_none() {
        let tmp = std::env::temp_dir().join(format!("bnt-find-tool-{}", std::process::id()));
        let bin = tmp.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let ps = bin.join("ps");
        fs::write(&ps, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&ps, fs::Permissions::from_mode(0o755)).unwrap();
        let cands = [PathBuf::from("/no/such/ps")];
        let got = find_tool("ps", &cands, Some(bin.as_os_str()));
        let none = find_tool("ps", &cands, None);
        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(got, Some(ps));
        assert_eq!(none, None);
    }
}
