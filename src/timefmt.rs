//! Time. The ledger keeps UNIX milliseconds; display and dates use the local time of that moment (localtime_r, which
//! reads TZ; UTC when it cannot be read).

use std::time::{SystemTime, UNIX_EPOCH};

/// Now in UNIX milliseconds (0 if the clock is before 1970; `i64::MAX` past the year 292 million).
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The offset of local time from UTC at that moment, in ms (tm_gmtoff of localtime_r; 0 = UTC when it cannot be read).
pub fn offset_ms(ms: i64) -> i64 {
    // time_t and tm_gmtoff are i64 on the 64-bit Unix targets; another width fails to compile instead of truncating.
    let t: libc::time_t = ms.div_euclid(1000);
    // SAFETY: tm is a C struct for which all zeros is a valid value; localtime_r only reads t and writes tm.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() { 0 } else { tm.tm_gmtoff * 1000 }
}

/// The epoch ms of 00:00 local time of a calendar day (days since 1970-01-01). A daylight saving change is matched by
/// the offset before and after.
pub fn local_midnight_ms(days: i64) -> i64 {
    local_naive_ms(days * 86_400_000)
}

/// The epoch ms of a local wall-clock time given as ms since 1970-01-01 00:00 of the local calendar.
fn local_naive_ms(naive: i64) -> i64 {
    let t = naive - offset_ms(naive);
    naive - offset_ms(t)
}

/// Reads a local time `YYYY-MM-DD` (00:00 of that day) or `YYYY-MM-DDTHH:MM` into epoch ms. None when it is not one of
/// these forms or not a real date and time.
pub fn parse_local(s: &str) -> Option<i64> {
    let (day, clock) = match s.split_once('T') {
        Some((d, c)) => (d, Some(c)),
        None => (s, None),
    };
    let num = |t: &str, len: usize| -> Option<i64> {
        (t.len() == len && t.bytes().all(|c| c.is_ascii_digit()))
            .then(|| t.parse().ok())
            .flatten()
    };
    let mut ymd = day.split('-');
    let (y, m, d) = (
        num(ymd.next()?, 4)?,
        num(ymd.next()?, 2)?,
        num(ymd.next()?, 2)?,
    );
    let days = crate::stats::days_from_civil(y, m, d);
    if ymd.next().is_some() || civil_from_days(days) != (y, m, d) {
        return None;
    }
    let mins = match clock {
        None => 0,
        Some(c) => {
            let (h, mi) = c.split_once(':')?;
            let (h, mi) = (num(h, 2)?, num(mi, 2)?);
            if h > 23 || mi > 59 {
                return None;
            }
            h * 60 + mi
        }
    };
    Some(local_naive_ms(days * 86_400_000 + mins * 60_000))
}

/// A moment split into the calendar and the clock.
struct Parts {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
}

/// The parts of `ms` in the local time with offset `off` ms.
fn parts_at(ms: i64, off: i64) -> Parts {
    let secs = (ms + off).div_euclid(1000);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    Parts {
        year,
        month,
        day,
        hour: rem / 3600,
        minute: rem % 3600 / 60,
        second: rem % 60,
    }
}

/// `YYYY-MM-DD HH:MM:SS` at offset `off` ms (so tests can write the expected value without depending on TZ).
pub fn full_at(ms: i64, off: i64) -> String {
    let p = parts_at(ms, off);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        p.year, p.month, p.day, p.hour, p.minute, p.second
    )
}

/// `YYYYmmdd-HHMMSS` at offset `off` ms.
pub fn compact_at(ms: i64, off: i64) -> String {
    let p = parts_at(ms, off);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        p.year, p.month, p.day, p.hour, p.minute, p.second
    )
}

/// `MM-DD HH:MM` at offset `off` ms.
pub fn minute_at(ms: i64, off: i64) -> String {
    let p = parts_at(ms, off);
    format!("{:02}-{:02} {:02}:{:02}", p.month, p.day, p.hour, p.minute)
}

/// `YYYY-MM-DD HH:MM:SS` in local time.
pub fn local_full(ms: i64) -> String {
    full_at(ms, offset_ms(ms))
}

/// `MM-DD HH:MM` in local time (short display).
pub fn local_minute(ms: i64) -> String {
    minute_at(ms, offset_ms(ms))
}

/// `YYYYmmdd-HHMMSS` in local time (for file names).
pub fn local_compact(ms: i64) -> String {
    compact_at(ms, offset_ms(ms))
}

/// The local calendar day of a moment, in days since 1970-01-01.
pub fn local_day(ms: i64) -> i64 {
    (ms + offset_ms(ms)).div_euclid(86_400_000)
}

/// Whole minutes passed (rounded down; 0 for a time in the future).
pub fn minutes_since(ms: i64, now: i64) -> i64 {
    (now - ms).max(0) / 60_000
}

/// Days since 1970-01-01 to (year, month, day) (civil_from_days by Howard Hinnant).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTC+9, written by hand so the tests do not depend on TZ.
    const PLUS_9: i64 = 9 * 3600 * 1000;

    #[test]
    fn formats_at_a_fixed_offset() {
        // 2026-11-15T20:30:00Z
        let ms = 1_794_774_600_000;
        assert_eq!(full_at(ms, PLUS_9), "2026-11-16 05:30:00");
        assert_eq!(compact_at(ms, PLUS_9), "20261116-053000");
        assert_eq!(minute_at(ms, PLUS_9), "11-16 05:30");
        assert_eq!(full_at(0, PLUS_9), "1970-01-01 09:00:00");
        assert_eq!(full_at(-1000, 0), "1969-12-31 23:59:59");
    }

    #[test]
    fn parse_local_reads_day_and_minute() {
        // read back in the same local time (whatever TZ the test runs in)
        let back = |s: &str| parse_local(s).map(local_full);
        assert_eq!(back("2024-02-29").as_deref(), Some("2024-02-29 00:00:00"));
        assert_eq!(
            back("2024-02-29T13:05").as_deref(),
            Some("2024-02-29 13:05:00")
        );
        for bad in [
            "2023-02-29",
            "2024-13-01",
            "2024-2-29",
            "2024-02-29T24:00",
            "2024-02-29T13",
            "2024-02-29-01",
            "",
        ] {
            assert_eq!(parse_local(bad), None, "{bad}");
        }
    }

    #[test]
    fn leap_day() {
        // 2024-02-29T00:00:00Z
        assert_eq!(full_at(1_709_164_800_000, PLUS_9), "2024-02-29 09:00:00");
    }
}
