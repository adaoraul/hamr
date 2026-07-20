//! Tiny UTC timestamp formatting so we don't need a chrono/time dependency.

use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `2026-07-19T20-31-05` — filesystem-safe, for backup directory names.
pub fn utc_compact() -> String {
    format_utc(now_secs(), 'T', '-')
}

/// `2026-07-19 20:31:05 UTC` — human-readable, for commit messages.
pub fn utc_pretty() -> String {
    format!("{} UTC", format_utc(now_secs(), ' ', ':'))
}

fn format_utc(secs: u64, date_time_sep: char, time_sep: char) -> String {
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}{date_time_sep}{:02}{time_sep}{:02}{time_sep}{:02}",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

// Howard Hinnant's civil_from_days algorithm (proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_epochs() {
        assert_eq!(format_utc(0, 'T', '-'), "1970-01-01T00-00-00");
        // 2001-09-09 01:46:40 UTC
        assert_eq!(format_utc(1_000_000_000, 'T', '-'), "2001-09-09T01-46-40");
        assert_eq!(format_utc(1_000_000_000, ' ', ':'), "2001-09-09 01:46:40");
    }

    #[test]
    fn handles_leap_days() {
        // 2024-02-29 12:00:00 UTC
        assert_eq!(format_utc(1_709_208_000, 'T', '-'), "2024-02-29T12-00-00");
    }
}
