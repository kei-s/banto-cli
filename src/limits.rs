//! Limits and defaults that are not personal settings. Personal settings (parallelism, concurrency, models, free
//! space thresholds, always-ask) live in `src/config.rs`.

use std::time::Duration;

/// A job still closing after this long shows in status.
pub const CLOSING_STALE_MS: i64 = 10 * 60 * 1000;

/// How many times one `bnt land` runs `bnt sync` before it stops (`sync-max`): the base keeps moving.
pub const LAND_SYNC_MAX: u32 = 3;

/// The default base branch of a job (kind repo and machine).
pub const BASE_DEFAULT: &str = "main";

/// The load gate threshold per CPU (1-minute load average; default threshold = CPU count × this). At or above it,
/// start and worker refuse, and the watcher takes off its wake mark. The middle of the range 0.9 to 1.1 that sources
/// give.
pub const LOAD_PER_CPU: f64 = 1.0;

/// The load gate threshold when the CPU count cannot be read.
pub const WAKE_LOAD_MAX: f64 = 20.0;

/// The margin under the threshold that the watcher needs before it wakes someone because there is room (default margin
/// = threshold × this; it wakes only below threshold − margin). Without it, wake → refuse → wake repeats at the edge.
pub const WAKE_LOAD_MARGIN_RATIO: f64 = 0.1;

/// The memory one lead needs (GiB; default lead limit = max(1, min(CPU count, floor(memory GiB / this)))). The common
/// "RAM / 2 GB" rule for parallel builds.
pub const LEAD_RAM_GIB: u64 = 2;

/// The lead limit when the CPU count or the memory cannot be read.
pub const MAX_LEADS_FALLBACK: u32 = 4;

const GIB: u64 = 1024 * 1024 * 1024;

/// Defaults that come from the CPU count and the memory ([`derive`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Derived {
    /// The load gate threshold.
    pub load_max: f64,
    /// How many leads may run at once.
    pub max_leads: u32,
}

/// The defaults from the CPU count and the memory in bytes. A value that could not be read is None, and what depends
/// on it takes the fixed default ([`WAKE_LOAD_MAX`], [`MAX_LEADS_FALLBACK`]).
pub fn derive(ncpu: Option<u32>, ram_bytes: Option<u64>) -> Derived {
    let load_max = ncpu.map_or(WAKE_LOAD_MAX, |n| f64::from(n) * LOAD_PER_CPU);
    let max_leads = match (ncpu, ram_bytes) {
        (Some(n), Some(r)) => {
            let by_ram = u32::try_from(r / GIB / LEAD_RAM_GIB).unwrap_or(u32::MAX);
            n.min(by_ram).max(1)
        }
        _ => MAX_LEADS_FALLBACK,
    };
    Derived {
        load_max,
        max_leads,
    }
}

/// The default wake margin (threshold × [`WAKE_LOAD_MARGIN_RATIO`]).
pub fn wake_margin_for(load_max: f64) -> f64 {
    load_max * WAKE_LOAD_MARGIN_RATIO
}

/// The CPU count of this machine (`available_parallelism`; None when it cannot be read).
pub fn machine_ncpu() -> Option<u32> {
    std::thread::available_parallelism()
        .ok()
        .and_then(|n| u32::try_from(n.get()).ok())
}

/// The physical memory of this machine in bytes (pages × page size from `sysconf`; None when it cannot be read).
pub fn machine_ram_bytes() -> Option<u64> {
    // SAFETY: sysconf only returns the value of its argument (-1 on failure).
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let pages = u64::try_from(pages).ok().filter(|p| *p > 0)?;
    let size = u64::try_from(size).ok().filter(|s| *s > 0)?;
    pages.checked_mul(size)
}

/// The default total size (bytes) that `bnt worker` copies to backup/<task>/ for a machine job outside git
/// (`BANTO_NOGIT_BACKUP_MAX` replaces it). What goes past it is not copied and shows as a warning.
pub const NOGIT_BACKUP_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The most failed checks `post rework --from-pr` writes to its JSON.
pub const PR_FEEDBACK_CHECKS_MAX: usize = 5;

/// How many last lines of `gh run view --log-failed` `post rework --from-pr` keeps per failed check.
pub const PR_FEEDBACK_LOG_LINES: usize = 150;

/// The most review threads `post rework --from-pr` reads (reviewThreads(first:) of gh api graphql; no paging).
pub const PR_FEEDBACK_THREADS_MAX: usize = 100;

/// How many last lines of the log `bnt report --verify-log` copies into the ## VERIFY of the report.
pub const REPORT_VERIFY_TAIL_LINES: usize = 20;

/// The size limit (bytes) inside one wrap of outside text (the same as `message::INBOX_ONE_MAX`). Past it, a log keeps
/// its end and anything else its head.
pub const EXTERNAL_TEXT_MAX: usize = 16 * 1024;

/// The size limit (bytes) where outside text is squeezed to one line (check names, lines of gh stderr).
pub const EXTERNAL_INLINE_MAX: usize = 200;

/// How many characters (after normalizing) a body line of a message must share with recorded outside text to count as
/// a copy of it.
pub const EXTERNAL_COPY_MIN: usize = 20;

/// The surface words.
pub const SURFACE_SDK: &str = "sdk";
pub const SURFACE_TERM: &str = "term";

/// The default wait (ms) from creation to claim. A row past it with no socket and no live owner pid is lost (why
/// `never-claimed`). The host loads node and the SDK and waits for the agent to start before it claims, so this must
/// allow tens of seconds. `BANTO_SDK_CLAIM_GRACE_MS` → `[limits] sdk_claim_grace_ms` → this.
pub const CLAIM_GRACE_MS: i64 = 120_000;

/// The default SETUP time limit (`BANTO_SETUP_TIMEOUT_S` → `[limits] setup_timeout_s` → this).
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(1200);
/// The default limit of the start check (the trust prompt) (`BANTO_TRUST_WAIT_MS` → `[limits] trust_wait_ms` → this;
/// the interval is `BANTO_TRUST_POLL_MS`).
pub const TRUST_WAIT_MS: u64 = 40_000;

/// The default git time limit, push included (`BANTO_GIT_TIMEOUT_S` → `[limits] git_timeout_s` → this).
pub const GIT_TIMEOUT: Duration = Duration::from_secs(120);
/// The default gh time limit (`BANTO_GH_TIMEOUT_S` → `[limits] gh_timeout_s` → this).
pub const GH_TIMEOUT: Duration = Duration::from_secs(60);

/// The most times the banto is woken for one held job's PR during one hold (`heldpr::wake`). Holding it again starts a
/// new count; this bounds gh flapping between readable and not, which swaps the reason woken for.
pub const HELD_PR_WAKES_MAX: u32 = 3;

/// The default total size limit of the backups: the ledger size × this (or the config default, if smaller).
pub const BACKUP_MAX_LEDGER_FACTOR: u64 = 20;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_follows_cpu_and_memory() {
        let d = derive(Some(8), Some(8 * GIB));
        assert_eq!(d.load_max, 8.0);
        assert_eq!(d.max_leads, 4);
        // Little memory never goes below 1; few CPUs cap it.
        assert_eq!(derive(Some(2), Some(GIB)).max_leads, 1);
        assert_eq!(derive(Some(2), Some(64 * GIB)).max_leads, 2);
        assert_eq!(derive(Some(2), Some(64 * GIB)).load_max, 2.0);
        // What cannot be read takes the fixed defaults.
        assert_eq!(derive(None, None).load_max, 20.0);
        assert_eq!(derive(None, Some(64 * GIB)).max_leads, 4);
        assert_eq!(wake_margin_for(20.0), 2.0);
    }
}
