//! Thin OS helpers shared by several modules: whether a pid or a process group is
//! alive, a file's mtime, and the flock files under `locks/` (open, try, retry, and remove when nobody holds it).

use std::fs::{self, File};
use std::path::Path;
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
