//! Time helpers. Pure for now: no FFI lives outside `sys/` and `platform/` (roadmap §9).
//!
//! Wall time is Unix seconds; monotonic time is milliseconds from an unspecified epoch.
//! Local-time conversion will be provided by the OS source layer, not here.

use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static PROCESS_START: OnceLock<Instant> = OnceLock::new();

pub trait Clock {
    fn now_wall(&self) -> i64;
    fn now_mono(&self) -> u64;
}

impl<C: Clock + ?Sized> Clock for &mut C {
    fn now_wall(&self) -> i64 {
        (**self).now_wall()
    }

    fn now_mono(&self) -> u64 {
        (**self).now_mono()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_wall(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .min(i64::MAX as u64) as i64
    }

    fn now_mono(&self) -> u64 {
        // A real monotonic clock anchored at process start; only differences are meaningful.
        PROCESS_START
            .get_or_init(Instant::now)
            .elapsed()
            .as_millis()
            .min(u64::MAX as u128) as u64
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FakeClock {
    pub wall: i64,
    pub mono: u64,
}

impl Clock for FakeClock {
    fn now_wall(&self) -> i64 {
        self.wall
    }

    fn now_mono(&self) -> u64 {
        self.mono
    }
}

/// Format a Unix timestamp as UTC `YYYY-MM-DDTHH:MM:SSZ` using pure civil-date arithmetic.
pub fn format_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Parse the UTC format written by [`format_utc`]. Returns Unix seconds.
pub fn parse_utc(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let year: i32 = text[0..4].parse().ok()?;
    let month: u32 = text[5..7].parse().ok()?;
    let day: u32 = text[8..10].parse().ok()?;
    let hour: i64 = text[11..13].parse().ok()?;
    let minute: i64 = text[14..16].parse().ok()?;
    let second: i64 = text[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = year as i64 - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    y += if m <= 2 { 1 } else { 0 };
    (y as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_formatting_matches_known_values() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_765_123_200), "2025-12-07T16:00:00Z");
        assert_eq!(format_utc(-1), "1969-12-31T23:59:59Z");
        for secs in [-1, 0, 1_765_123_200, 2_000_000_000] {
            assert_eq!(parse_utc(&format_utc(secs)), Some(secs));
        }
        assert!(parse_utc("not a date").is_none());
        assert!(parse_utc("2025-02-31T00:00:00Z").is_none());
        assert!(parse_utc("2025-04-31T00:00:00Z").is_none());
        assert!(parse_utc("2025-13-01T00:00:00Z").is_none());
        assert!(parse_utc("2024-02-29T00:00:00Z").is_some());
        assert!(parse_utc("2025-02-29T00:00:00Z").is_none());
    }
}
