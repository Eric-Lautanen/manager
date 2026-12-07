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
    }
}
