//! Small display helpers: secret masking and times.

use std::time::{SystemTime, UNIX_EPOCH};

/// Header and env values can hold secrets. The mask has a fixed width so it does not leak
/// the value's length; empty values stay empty.
pub fn mask(value: &str) -> String {
    if value.is_empty() { String::new() } else { "••••••••".to_owned() }
}

pub fn shown(value: &str, reveal: bool) -> String {
    if reveal { value.to_owned() } else { mask(value) }
}

/// `3d 4h`, `2h 5m`, `4m 10s`, `12s`.
pub fn duration(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let (d, h, m, s) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// How long before `now_ms` the epoch-millisecond `ms` was: `5m 2s ago`.
pub fn ago(ms: u64, now_ms: u64) -> String {
    format!("{} ago", duration(now_ms.saturating_sub(ms) as f64 / 1000.0))
}

/// Local wall-clock `HH:MM:SS` for epoch milliseconds.
#[cfg(unix)]
pub fn clock(ms: u64) -> String {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r writes only into the zeroed `tm` we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return utc_clock(ms);
    }
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}

#[cfg(not(unix))]
pub fn clock(ms: u64) -> String {
    utc_clock(ms)
}

fn utc_clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_values_without_leaking_length() {
        assert_eq!(mask("Bearer abc"), "••••••••");
        assert_eq!(mask("x"), mask("a-much-longer-secret-value"));
        assert_eq!(mask(""), "");
        assert_eq!(shown("tok", false), "••••••••");
        assert_eq!(shown("tok", true), "tok");
    }

    #[test]
    fn formats_durations() {
        assert_eq!(duration(12.7), "12s");
        assert_eq!(duration(250.0), "4m 10s");
        assert_eq!(duration(7500.0), "2h 5m");
        assert_eq!(duration(3.0 * 86_400.0 + 4.0 * 3600.0), "3d 4h");
        assert_eq!(ago(1_000, 6_500), "5s ago");
        assert_eq!(ago(9_000, 1_000), "0s ago");
    }

    #[test]
    fn utc_clock_wraps_days() {
        assert_eq!(utc_clock((86_400 + 3661) * 1000), "01:01:01");
    }
}
