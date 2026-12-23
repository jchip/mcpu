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

/// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Epoch milliseconds as JavaScript's `toISOString()`: `2026-12-24T00:00:00.000Z`.
pub fn iso(ms: u64) -> String {
    let (secs, millis) = ((ms / 1000) as i64, ms % 1000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z", t / 3600, t / 60 % 60, t % 60)
}

/// Parses a UTC ISO time (`YYYY-MM-DDTHH:MM:SS[.fff]Z`) to epoch milliseconds.
pub fn parse_iso(s: &str) -> Option<u64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut date = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, mo, d) = (date.next()??, date.next()??, date.next()??);
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut hms = hms.splitn(3, ':').map(|p| p.parse::<i64>().ok());
    let (h, mi, sec) = (hms.next()??, hms.next()??, hms.next()??);
    let millis = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().chain("000".chars()).take(3).collect();
        digits.parse::<i64>().ok()?
    };
    let ok = (1..=12).contains(&mo) && (1..=31).contains(&d) && h < 24 && mi < 60 && sec < 61;
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec;
    (ok && secs >= 0).then_some(secs as u64 * 1000 + millis as u64)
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
    }

    #[test]
    fn iso_round_trips() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_767_225_600_123), "2026-01-01T00:00:00.123Z");
        assert_eq!(parse_iso("2026-01-01T00:00:00.123Z"), Some(1_767_225_600_123));
        assert_eq!(parse_iso("2024-02-29T23:59:59Z"), Some(1_709_251_199_000));
        assert_eq!(iso(1_709_251_199_000), "2024-02-29T23:59:59.000Z");
        assert_eq!(parse_iso("2026-01-01T00:00:00.1Z"), Some(1_767_225_600_100));
        assert_eq!(parse_iso("2026-01-01 00:00:00Z"), None);
        assert_eq!(parse_iso("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_iso("nope"), None);
    }

    #[test]
    fn utc_clock_wraps_days() {
        assert_eq!(utc_clock((86_400 + 3661) * 1000), "01:01:01");
    }
}
