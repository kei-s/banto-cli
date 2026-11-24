//! Saturating number conversions, so that a cast never wraps or truncates silently.

/// A count or an index as `u32` (`u32::MAX` past it).
pub fn count_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A count as `i64` (`i64::MAX` past it).
pub fn count_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// A `u64` as `u32` (`u32::MAX` past it).
pub fn saturating_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
