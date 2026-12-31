//! Indexer date parsing (NewznabDates.kt port).

use std::sync::OnceLock;

fn rfc_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:[a-z]{3},\s*)?(\d{1,2})\s+([a-z]{3})\s+(\d{4})\s+(\d{2}):(\d{2})(?::(\d{2}))?\s+(GMT|[+-]\d{4})").unwrap()
    })
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 => {
            if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's days_from_civil).
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// RFC 1123 as java.time reads it: optional day name, GMT or ±HHMM offset.
pub fn rfc1123(value: &str) -> Option<i64> {
    let m = rfc_re().captures(value.trim())?;
    let day: i64 = m.get(1)?.as_str().parse().ok()?;
    let month_name = m.get(2)?.as_str().to_ascii_lowercase();
    let month = MONTHS.iter().position(|&x| x == month_name)? as i64 + 1;
    let year: i64 = m.get(3)?.as_str().parse().ok()?;
    let hour: i64 = m.get(4)?.as_str().parse().ok()?;
    let minute: i64 = m.get(5)?.as_str().parse().ok()?;
    let second: i64 = m.get(6).map(|g| g.as_str().parse().unwrap_or(0)).unwrap_or(0);
    let zone = m.get(7)?.as_str();
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    if !(1..=days_in(year, month)).contains(&day) {
        return None;
    }
    let offset_minutes: i64 = if zone.eq_ignore_ascii_case("GMT") {
        0
    } else {
        let sign: i64 = if zone.starts_with('-') { -1 } else { 1 };
        let hours: i64 = zone[1..3].parse().ok()?;
        let minutes: i64 = zone[3..5].parse().ok()?;
        sign * (hours * 60 + minutes)
    };
    let local_ms = ((days_from_civil(year, month, day) * 24 + hour) * 60 + minute) * 60_000 + second * 1000;
    Some(local_ms - offset_minutes * 60_000)
}

/// ISO yyyy-MM-dd at UTC midnight (NewznabDates.day).
pub fn day(value: &str) -> Option<i64> {
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    if parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        return None;
    }
    let year: i64 = parts[0].parse().ok()?;
    let month: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=days_in(year, month)).contains(&d) {
        return None;
    }
    Some(days_from_civil(year, month, d) * 86_400_000)
}

/// Epoch ms: RFC 1123, ISO 8601 instant, or epoch seconds/ms count.
pub fn parse(value: &str) -> Option<i64> {
    if let Some(v) = rfc1123(value) {
        return Some(v);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(value.trim()) {
        return Some(dt.timestamp_millis());
    }
    // ISO instant without offset is not accepted by Kotlin's Instant.parse either.
    if let Ok(v) = value.trim().parse::<i64>() {
        if v > 0 && v < i64::MAX / 1000 {
            return Some(if v < 100_000_000_000 { v * 1000 } else { v });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc1123_dates() {
        // Wed, 01 Jan 2025 00:00:00 GMT == 1735689600000
        assert_eq!(rfc1123("Wed, 01 Jan 2025 00:00:00 GMT"), Some(1_735_689_600_000));
        assert_eq!(rfc1123("01 Jan 2025 01:00:00 +0100"), Some(1_735_689_600_000));
        assert_eq!(rfc1123("32 Jan 2025 00:00:00 GMT"), None);
    }

    #[test]
    fn epoch_counts() {
        assert_eq!(parse("1735689600"), Some(1_735_689_600_000));
        assert_eq!(parse("1735689600000"), Some(1_735_689_600_000));
        assert_eq!(day("2025-01-01"), Some(1_735_689_600_000));
    }
}
