//! Thin OS helpers shared by several modules: whether a pid or a process group is alive, when a process started, a file's mtime, where an
//! outside tool (ps) is, the parents of this process, the flock files under `locks/` (open, try, retry, and remove when nobody holds it), starting
//! bnt itself as a detached child, starting and stopping a child in its own session, the stop signals of a command that
//! has a child, and a wait for writes to a file.

use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::env::Env;
use crate::error::Res;
use crate::names;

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

/// When the process `pid` started, as a number to compare with one read earlier: the system gives the pid of an ended
/// process to another one, which started at another time (macOS: microseconds since the epoch; Linux: clock ticks since
/// the boot). None when no such process runs (also one that ended and is not waited for yet) or it is another user's.
/// Starts no process, so it is cheap enough for every read.
#[cfg(target_vendor = "apple")]
pub fn proc_started(pid: i64) -> Option<i64> {
    let pid = libc::pid_t::try_from(pid).ok().filter(|p| *p > 0)?;
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: an all-zero proc_bsdinfo is valid, and the call writes at most `size` bytes into it
    let (n, info) = unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let n = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size);
        (n, info)
    };
    if n != size {
        return None;
    }
    let sec = i64::try_from(info.pbi_start_tvsec).ok()?;
    sec.checked_mul(1_000_000)?
        .checked_add(i64::try_from(info.pbi_start_tvusec).ok()?)
}

#[cfg(not(target_vendor = "apple"))]
pub fn proc_started(pid: i64) -> Option<i64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // the name of the program (the second field, in parentheses) may hold spaces and parentheses
    let mut rest = stat.rsplit_once(')')?.1.split_whitespace();
    if matches!(rest.next()?, "Z" | "X") {
        return None;
    }
    // the state was the third field; the start time is the 22nd
    rest.nth(18)?.parse().ok()
}

/// Whether anyone is still left in the process group `pgid` (a child started in its own session)
pub fn group_alive(pgid: u32) -> bool {
    match libc::pid_t::try_from(pgid) {
        Ok(p) if p > 0 => signal0(-p),
        _ => false,
    }
}

/// A TERM, INT or HUP came after [`catch_stop_signals`].
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

/// From now on TERM, INT and HUP only set the mark that [`stop_requested`] reads, so a command that has a child can
/// stop it before it ends. Without SA_RESTART, so a write that waits for its reader returns too.
pub fn catch_stop_signals() {
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the zeroed sigaction is valid (empty mask, no flags), and the handler only stores an atomic
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_stop_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            libc::sigaction(sig, &raw const sa, std::ptr::null_mut());
        }
    }
}

/// Whether a signal of [`catch_stop_signals`] came.
pub fn stop_requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// Wakes on writes to one file (kqueue). The file stays open while this lives, so never use it for a file whose fcntl
/// locks this process holds (closing any fd of a file drops them; the WAL of SQLite has none).
pub struct WriteWatch {
    #[cfg(target_vendor = "apple")]
    kq: std::os::fd::OwnedFd,
    #[cfg(target_vendor = "apple")]
    _file: File,
}

#[cfg(target_vendor = "apple")]
impl WriteWatch {
    pub fn new(p: &Path) -> std::io::Result<WriteWatch> {
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
        let file = File::open(p)?;
        // SAFETY: kqueue takes no argument and returns a new fd or -1
        let fd = unsafe { libc::kqueue() };
        if fd == -1 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: fd is a new fd that nothing else owns
        let kq = unsafe { OwnedFd::from_raw_fd(fd) };
        let want = libc::kevent {
            ident: file.as_raw_fd().unsigned_abs() as usize,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_WRITE | libc::NOTE_EXTEND,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: one change to read and no room for events
        let n = unsafe {
            libc::kevent(
                kq.as_raw_fd(),
                &raw const want,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if n == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(WriteWatch { kq, _file: file })
    }

    /// Waits up to `max`. True when the file was written since the last call; false after `max` or on a signal.
    pub fn wait(&self, max: Duration) -> bool {
        use std::os::fd::AsRawFd as _;
        let limit = libc::timespec {
            tv_sec: libc::time_t::try_from(max.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_nsec: libc::c_long::from(max.subsec_nanos().cast_signed()),
        };
        // SAFETY: an all-zero kevent is valid, and the call writes at most the one event it has room for
        unsafe {
            let mut got: libc::kevent = std::mem::zeroed();
            libc::kevent(
                self.kq.as_raw_fd(),
                std::ptr::null(),
                0,
                &raw mut got,
                1,
                &raw const limit,
            ) > 0
        }
    }
}

#[cfg(not(target_vendor = "apple"))]
impl WriteWatch {
    /// There is no kqueue here: the caller polls.
    pub fn new(_: &Path) -> std::io::Result<WriteWatch> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub fn wait(&self, max: Duration) -> bool {
        std::thread::sleep(max);
        false
    }
}

/// A door for tests (only reached with `BANTO_DEV=1`): while the file `hold` exists, writes `<hold>.ready` and waits
/// until the file is removed (up to 10 seconds). Nothing when the file does not exist.
pub fn dev_hold(hold: &Path) {
    if !hold.exists() {
        return;
    }
    let _ = fs::write(hold.with_extension("ready"), "");
    let end = Instant::now() + Duration::from_secs(10);
    while hold.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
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

/// The lowest fd number [`pass_to_children`] gives. bash as an interactive login shell (`-lic`, how commands are run)
/// closes the inherited fds 3 to 19 when it starts, so a lower number would not reach the command.
const PASSED_FD_MIN: libc::c_int = 20;

/// A copy of the file that children started after this inherit (a new fd of at least [`PASSED_FD_MIN`], without
/// FD_CLOEXEC). A flock belongs to the open file and lives as long as any copy of the fd, so a lock passed this way stays
/// taken until the children that got it end too.
pub fn pass_to_children(f: &File) -> Res<File> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    // SAFETY: F_DUPFD only makes a new fd for the open file that f keeps open; the new fd has no FD_CLOEXEC
    let fd = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_DUPFD, PASSED_FD_MIN) };
    if fd == -1 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: fd is a new fd that nothing else owns
    Ok(unsafe { File::from_raw_fd(fd) })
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

/// A process above this one ([`ancestors`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parent {
    pub pid: u32,
    /// How long ago it started (None when ps did not tell).
    pub age: Option<Duration>,
}

/// What [`ancestors`] found, nearest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parents {
    pub procs: Vec<Parent>,
    /// Whether the walk reached the top. False when it stopped at the limit or a parent is not in the list of ps.
    pub to_top: bool,
}

/// The processes above this one, up to `max` levels. None when the list of processes cannot be read (ps is not found or
/// failed), which is not the same as no parents.
pub fn ancestors(max: usize) -> Option<Parents> {
    let first = std::os::unix::process::parent_id();
    let o = tool("ps")?
        .args(["-axo", "pid=,ppid=,etime="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !o.status.success() {
        return None;
    }
    let table: HashMap<u32, (u32, Option<Duration>)> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            Some((pid, (ppid, it.next().and_then(parse_etime))))
        })
        .collect();
    (!table.is_empty()).then(|| walk_up(&table, first, max))
}

/// The walk of [`ancestors`] over the table pid -> (parent, age). It takes no more steps than there are processes.
fn walk_up(table: &HashMap<u32, (u32, Option<Duration>)>, first: u32, max: usize) -> Parents {
    let mut procs = Vec::new();
    let mut pid = first;
    while pid > 1 && procs.len() < max.min(table.len()) {
        let row = table.get(&pid);
        procs.push(Parent {
            pid,
            age: row.and_then(|r| r.1),
        });
        match row {
            Some(r) => pid = r.0,
            None => break,
        }
    }
    Parents {
        procs,
        to_top: pid <= 1,
    }
}

/// Reads the etime of ps (`[[dd-]hh:]mm:ss`).
fn parse_etime(s: &str) -> Option<Duration> {
    let (days, clock) = match s.split_once('-') {
        Some((d, c)) => (d.parse::<u64>().ok()?, c),
        None => (0, s),
    };
    let secs = clock
        .split(':')
        .try_fold(0, |n, part| Some(n * 60 + part.parse::<u64>().ok()?))?;
    Some(Duration::from_secs(days * 86_400 + secs))
}

/// The Command that runs this bnt binary again with exactly `env` (nothing else of the caller's environment).
pub fn bnt_cmd(env: &Env) -> std::io::Result<Command> {
    let mut c = Command::new(std::env::current_exe()?);
    c.env_clear().envs(env.iter());
    Ok(c)
}

/// How a detached child ([`spawn_detached`]) leaves its parent.
#[derive(Debug, Clone, Copy)]
pub enum Detach {
    /// its own process group (it does not hold on to the caller's group or output pipe)
    Group,
    /// its own session and group ([`new_session`]), so stopping the caller's terminal does not take it along
    Session,
}

/// Starts `c` with stdin, stdout and stderr dropped, in its own group or session, and does not wait for it. With
/// [`names::CHILD_LOG`] set, it appends the child's pid (also the number of its group) to that file, so a test can stop
/// what its commands left running when it ends.
pub fn spawn_detached(env: &Env, c: &mut Command, how: Detach) -> std::io::Result<Child> {
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match how {
        Detach::Group => {
            c.process_group(0);
        }
        Detach::Session => new_session(c),
    }
    let child = c.spawn()?;
    if let Some(path) = env.banto(names::CHILD_LOG)
        && let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path)
    {
        use std::io::Write as _;
        // one write per line: several processes append to the same file
        let _ = f.write_all(format!("{}\n", child.id()).as_bytes());
    }
    Ok(child)
}

fn kill_group(pid: u32, sig: i32) {
    // SAFETY: it only sends a signal to the process group of its own child (the same number as the pid)
    unsafe {
        libc::kill(-pid.cast_signed(), sig);
    }
}

/// How a timeout stops a child started with [`new_session`] (VERIFY, `bnt slot`, [`crate::ext::proc::run_ext`]). An interactive shell (-i) ignores TERM, so
/// the shell is killed first and cannot go on to the next line. The children are in the shell's group ([`new_session`];
/// VERIFY also has `set +m`), so [`stop_group`] sends TERM to the group, waits 3 seconds and kills the rest.
pub fn stop_tree(child: &mut std::process::Child) {
    let pid = child.id();
    let _ = child.kill();
    let _ = child.wait();
    stop_group(pid);
}

/// Sends TERM to the group of a child started with [`new_session`] (the number is the child's pid), waits 3 seconds and
/// kills the rest. Even after the child was reaped, the number is not reused while anyone is left in the group.
pub fn stop_group(pid: u32) {
    kill_group(pid, libc::SIGTERM);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) && group_alive(pid) {
        std::thread::sleep(Duration::from_millis(50));
    }
    kill_group(pid, libc::SIGKILL);
}

/// Starts the child in a new session (and group; the number is the child's pid). Away from the controlling terminal, an
/// interactive shell does not take the terminal, and without job control the grandchildren join the shell's group (so
/// [`stop_group`] can stop them).
pub fn new_session(c: &mut Command) {
    // SAFETY: it only calls setsid between fork and exec (async-signal-safe)
    unsafe {
        c.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn walk_up_tells_the_top_from_a_missing_parent_and_the_limit() {
        let table = HashMap::from([(30, (20, None)), (20, (1, None)), (50, (40, None))]);
        let got = |first, max| {
            let p = walk_up(&table, first, max);
            let pids: Vec<u32> = p.procs.iter().map(|p| p.pid).collect();
            (pids, p.to_top)
        };
        assert_eq!(got(30, usize::MAX), (vec![30, 20], true));
        assert_eq!(got(1, usize::MAX), (vec![], true));
        // 40 is not in the list
        assert_eq!(got(50, usize::MAX), (vec![50, 40], false));
        assert_eq!(got(30, 1), (vec![30], false));
        // a list read while pids changed may have a ring
        let ring = HashMap::from([(30, (20, None)), (20, (30, None))]);
        assert!(!walk_up(&ring, 30, usize::MAX).to_top);
    }

    #[test]
    fn proc_started_tells_a_running_process_from_an_ended_one() {
        let mut c = Command::new("/bin/cat")
            .env_clear()
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = i64::from(c.id());
        let started = proc_started(pid);
        assert!(started.is_some());
        assert_eq!(proc_started(pid), started);
        // ended, first not waited for (its pid still answers a signal), then gone
        c.kill().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while proc_started(pid).is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(pid_alive(pid));
        assert_eq!(proc_started(pid), None);
        c.wait().unwrap();
        assert_eq!(proc_started(pid), None);
    }

    #[test]
    fn etime_is_read_with_and_without_hours_and_days() {
        let secs = |s| parse_etime(s).map(|d| d.as_secs());
        assert_eq!(secs("01:02"), Some(62));
        assert_eq!(secs("03:00:05"), Some(10_805));
        assert_eq!(secs("2-01:00:00"), Some(176_400));
        assert_eq!(secs("-"), None);
    }

    #[test]
    fn find_tool_falls_back_to_path_then_none() {
        let tmp = crate::testdir::TestDir::new("find-tool");
        let bin = tmp.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let ps = bin.join("ps");
        fs::write(&ps, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&ps, fs::Permissions::from_mode(0o755)).unwrap();
        let cands = [PathBuf::from("/no/such/ps")];
        let got = find_tool("ps", &cands, Some(bin.as_os_str()));
        let none = find_tool("ps", &cands, None);
        assert_eq!(got, Some(ps));
        assert_eq!(none, None);
    }
}
