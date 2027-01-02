//! Limits and defaults that are not personal settings. Personal settings (parallelism, concurrency, models, free
//! space thresholds, always-ask) live in `src/config.rs`.

use std::time::Duration;

/// A job still closing after this long shows in status.
pub const CLOSING_STALE_MS: i64 = 10 * 60 * 1000;

/// How many times one `bnt land` runs `bnt sync` before it stops (`sync-max`): the base keeps moving.
pub const LAND_SYNC_MAX: u32 = 3;

/// How many times `bnt automerge enable` and `bnt sync` try again to turn auto-merge on while GitHub has not caught up
/// with a change made just before ([`crate::flow::EnableFailure::NotCaughtUp`]). With [`ENABLE_RETRY_MS`] the waits are
/// 2, 4 and 8 s: GitHub had caught up 8 to 9 s after the failures seen after a push. Only the failing path waits.
pub const ENABLE_RETRIES: u32 = 3;

/// The wait before the first of those tries (ms); each later wait is twice the one before (`BANTO_ENABLE_RETRY_MS`
/// replaces it).
pub const ENABLE_RETRY_MS: u64 = 2000;

/// The default base branch of a job (kind repo and machine).
pub const BASE_DEFAULT: &str = "main";

/// The margin under the load gate threshold (only when one is set) that the watcher needs before it wakes someone because there is room (default margin
/// = threshold × this; it wakes only below threshold − margin). Without it, wake → refuse → wake repeats at the edge.
pub const WAKE_LOAD_MARGIN_RATIO: f64 = 0.1;

/// The memory one lead needs (GiB; default lead limit = max(1, min(CPU count, floor(memory GiB / this)))). The common
/// "RAM / 2 GB" rule for parallel builds.
pub const LEAD_RAM_GIB: u64 = 2;

/// The lead limit when the CPU count or the memory cannot be read.
pub const MAX_LEADS_FALLBACK: u32 = 4;

const GIB: u64 = 1024 * 1024 * 1024;

/// The default lead limit from the CPU count and the memory in bytes. When either cannot be read (None), the fixed
/// default [`MAX_LEADS_FALLBACK`].
pub fn derive_max_leads(ncpu: Option<u32>, ram_bytes: Option<u64>) -> u32 {
    match (ncpu, ram_bytes) {
        (Some(n), Some(r)) => {
            let by_ram = u32::try_from(r / GIB / LEAD_RAM_GIB).unwrap_or(u32::MAX);
            n.min(by_ram).max(1)
        }
        _ => MAX_LEADS_FALLBACK,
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

/// How long (minutes, in `deliver::minute_ms` units) GitHub may show a held job's PR ready with auto-merge on before bnt
/// tells the banto that it was not merged (`heldpr::STALLED`). GitHub normally merges within seconds.
pub const HELD_PR_STALLED_MINUTES: i64 = 10;

/// How often (minutes, in `deliver::minute_ms` units) bnt reads a PR of a done job that may be merged without an approval
/// (`heldpr::done_targets`). Only the digest, once a day, uses the result. Also how often it tries to turn off an
/// auto-merge that gh could not turn off, once the banto was woken for it (`heldpr::Left::rests`).
pub const DONE_PR_READ_MINUTES: i64 = 30;

/// How long (ms) after its job closed such a PR is read. A merge after that is in no digest.
pub const DONE_PR_READ_MS: i64 = 7 * 86_400_000;

/// The most times the failed turns of one agent (the alarm agent-limited) wake the banto in any
/// [`FAILED_TURN_WAKE_WINDOW_MS`] (`alarm::wake`; spec/Wake.qnt ALARM_CAP). A long overload fails every retry; the window
/// bounds the rate and never silences an agent for good.
pub const FAILED_TURN_WAKES_MAX: usize = 3;
pub const FAILED_TURN_WAKE_WINDOW_MS: i64 = 30 * 60 * 1000;

/// The most times one answered ask that the banto has not read wakes the SDK banto, over all its conversations
/// (`ask::to_wake`; the wake at the answer counts). Past it the ask stays in the banto's inbox, the rewake of an unrelayed
/// ask goes on (`askrelay::rewake`), and the alarms of status name the waiting question (spec/Wake.qnt ASK_WAKES_MAX).
pub const ASK_WAKES_MAX: i64 = 1;

/// When the hook of a permission prompt tells the banto that nobody answers it (`hook::permission`, `permnotice`). First:
/// the screen (the `ui` role) has not read status for [`PERM_AWAY_MS`] and the prompt is [`PERM_YOUNG_MS`] old (a person at
/// the terminal answers first, as with Claude Code's own notice). The status stream reads at least every
/// `follow::FULL_MS`, so the first one is longer than that.
pub const PERM_AWAY_MS: i64 = 30_000;
pub const PERM_YOUNG_MS: i64 = 6_000;
/// Then: the screen reads, and the prompt has no answer for this long.
pub const PERM_LATE_MS: i64 = 5 * 60 * 1000;
/// The same while the prompt has a countdown.
pub const PERM_LATE_COUNTDOWN_MS: i64 = 30_000;

/// How long a lead's wait sees a worker or reviewer blocked with no open prompt before it returns, while the screen may
/// answer prompts: hc shows blocked a moment before the hook opens the row, and until the agent goes on after an answer.
pub const PERM_SETTLE: Duration = Duration::from_secs(2);

/// The default total size limit of the backups: the ledger size × this (or the config default, if smaller).
pub const BACKUP_MAX_LEDGER_FACTOR: u64 = 20;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_leads_follows_cpu_and_memory() {
        assert_eq!(derive_max_leads(Some(8), Some(8 * GIB)), 4);
        // Little memory never goes below 1; few CPUs cap it.
        assert_eq!(derive_max_leads(Some(2), Some(GIB)), 1);
        assert_eq!(derive_max_leads(Some(2), Some(64 * GIB)), 2);
        // What cannot be read takes the fixed default.
        assert_eq!(derive_max_leads(None, Some(64 * GIB)), 4);
        assert_eq!(wake_margin_for(20.0), 2.0);
    }
}
