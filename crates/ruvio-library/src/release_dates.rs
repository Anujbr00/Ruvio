//! Episode release-date parsing. Ports
//! `core/time/EpisodeReleaseDateParser.kt` exactly (same regexes,
//! same validation order, same first-match embedded behaviour),
//! implemented without a regex engine.
//!
//! Timezone handling mirrors the Kotlin platform object: plain dates
//! have no zone and are preserved as supplied; zoned timestamps use
//! their exact instant; zone-less timestamps are interpreted in the
//! viewer's timezone via the injected `local_datetime_to_epoch_ms`.
//! Tests/parity inject UTC implementations (Phase 3 Q2-A).

/// Kotlin `localIsoDateAtEpochMs`: epoch ms → local `yyyy-MM-dd`.
pub type LocalDateAt<'a> = &'a dyn Fn(i64) -> Option<String>;
/// Kotlin `localDateTimeToEpochMs`: normalised local
/// `yyyy-MM-ddTHH:mm:ss.mmm` → epoch ms.
pub type LocalDateTimeToEpochMs<'a> = &'a dyn Fn(&str) -> Option<i64>;

/// Everything the release-date rules need from the platform/clock,
/// injected by the composition root (Phase 3 Q2-A). Pure functions in
/// this crate never read a clock or the system timezone directly.
pub struct ReleaseContext<'a> {
    /// Local today as `yyyy-MM-dd` (Kotlin `todayIsoDate()`).
    pub today_iso_date: String,
    /// Current instant (Kotlin `EpisodeReleaseDatePlatform.nowEpochMs()`).
    pub now_epoch_ms: i64,
    pub local_date_at: LocalDateAt<'a>,
    pub local_datetime_to_epoch_ms: LocalDateTimeToEpochMs<'a>,
}

impl<'a> ReleaseContext<'a> {
    /// UTC context (used by tests and the parity harness).
    pub fn utc(today_iso_date: &str, now_epoch_ms: i64) -> ReleaseContext<'static> {
        ReleaseContext {
            today_iso_date: today_iso_date.to_string(),
            now_epoch_ms,
            local_date_at: &utc_local_date_at,
            local_datetime_to_epoch_ms: &utc_local_datetime_to_epoch_ms,
        }
    }
}

const MILLIS_PER_SECOND: i64 = 1_000;
const MILLIS_PER_MINUTE: i64 = 60 * MILLIS_PER_SECOND;
const MILLIS_PER_HOUR: i64 = 60 * MILLIS_PER_MINUTE;
const MILLIS_PER_DAY: i64 = 24 * MILLIS_PER_HOUR;

fn is_ascii_digit(b: u8) -> bool {
    b.is_ascii_digit()
}

fn days_in_month(year: i64, month: i64) -> i64 {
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

/// Days since 1970-01-01 (Hinnant's algorithm, as in the Kotlin source).
pub fn iso_epoch_day(year: i64, month: i64, day: i64) -> i64 {
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = if adjusted_year >= 0 {
        adjusted_year / 400
    } else {
        (adjusted_year - 399) / 400
    };
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Epoch day of a validated `yyyy-MM-dd` string (Kotlin `isoEpochDay(date)`,
/// which assumes the format; invalid input yields 0-based garbage in
/// Kotlin by throwing — callers only pass validated dates).
pub fn iso_epoch_day_of_date(date: &str) -> i64 {
    let parse = |range: std::ops::Range<usize>| date.get(range).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    iso_epoch_day(parse(0..4), parse(5..7), parse(8..10))
}

/// Inverse of [`iso_epoch_day`]: civil `(year, month, day)` for a day count.
pub fn civil_from_epoch_day(epoch_day: i64) -> (i64, i64, i64) {
    let z = epoch_day + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// `yyyy-MM-dd` for an epoch day.
pub fn format_iso_date(epoch_day: i64) -> String {
    let (y, m, d) = civil_from_epoch_day(epoch_day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// UTC `localIsoDateAtEpochMs`.
pub fn utc_local_date_at(epoch_ms: i64) -> Option<String> {
    Some(format_iso_date(epoch_ms.div_euclid(MILLIS_PER_DAY)))
}

/// UTC `localDateTimeToEpochMs` for the normalised local form
/// `yyyy-MM-ddTHH:mm:ss.mmm`.
pub fn utc_local_datetime_to_epoch_ms(normalized: &str) -> Option<i64> {
    let b = normalized.as_bytes();
    if b.len() != 23 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'.' {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        let s = normalized.get(range)?;
        if s.bytes().all(is_ascii_digit) {
            s.parse().ok()
        } else {
            None
        }
    };
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second, millis) = (num(11..13)?, num(14..16)?, num(17..19)?, num(20..23)?);
    if !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    Some(
        iso_epoch_day(year, month, day) * MILLIS_PER_DAY
            + hour * MILLIS_PER_HOUR
            + minute * MILLIS_PER_MINUTE
            + second * MILLIS_PER_SECOND
            + millis,
    )
}

/// Ports `parseIsoCalendarDate`: strict `yyyy-MM-dd` with real-calendar
/// validation. Returns the trimmed input on success.
pub fn parse_iso_calendar_date(value: Option<&str>) -> Option<String> {
    let date = value?.trim();
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let all_digits = [0..4, 5..7, 8..10]
        .iter()
        .all(|r| date[r.clone()].bytes().all(is_ascii_digit));
    if !all_digits {
        return None;
    }
    let year: i64 = date[0..4].parse().ok()?;
    let month: i64 = date[5..7].parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let day: i64 = date[8..10].parse().ok()?;
    if !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    Some(date.to_string())
}

#[derive(Debug, Clone, Copy)]
struct DateTimeComponents {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    millisecond: i64,
}

impl DateTimeComponents {
    fn to_utc_epoch_ms(&self) -> i64 {
        iso_epoch_day(self.year, self.month, self.day) * MILLIS_PER_DAY
            + self.hour * MILLIS_PER_HOUR
            + self.minute * MILLIS_PER_MINUTE
            + self.second * MILLIS_PER_SECOND
            + self.millisecond
    }

    fn normalized_local_date_time(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.millisecond
        )
    }
}

/// Parses `(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?`
/// at the start of `bytes`; returns components and consumed length.
/// Mirrors Kotlin `dateTimeComponentsOrNull` validation.
fn parse_datetime_prefix(bytes: &[u8]) -> Option<(DateTimeComponents, usize)> {
    // Fixed part: 19 bytes "yyyy-MM-ddTHH:mm:ss".
    if bytes.len() < 19 {
        return None;
    }
    let shape_ok = bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && [0..4, 5..7, 8..10, 11..13, 14..16, 17..19]
            .iter()
            .all(|r| bytes[r.clone()].iter().all(|b| is_ascii_digit(*b)));
    if !shape_ok {
        return None;
    }
    let num = |range: std::ops::Range<usize>, bytes: &[u8]| -> i64 {
        std::str::from_utf8(&bytes[range])
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    };
    let year = num(0..4, bytes);
    let month = num(5..7, bytes);
    if !(1..=12).contains(&month) {
        return None;
    }
    let day = num(8..10, bytes);
    let hour = num(11..13, bytes);
    if hour > 23 {
        return None;
    }
    let minute = num(14..16, bytes);
    if minute > 59 {
        return None;
    }
    let second = num(17..19, bytes);
    if second > 59 {
        return None;
    }
    if !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let mut consumed = 19usize;
    let mut millisecond = 0i64;
    if bytes.get(19) == Some(&b'.') {
        // (?:\.(\d{1,9}))? — 1..9 digits required if the dot is present.
        let start = 20usize;
        let mut end = start;
        while end < bytes.len() && end - start < 9 && is_ascii_digit(bytes[end]) {
            end += 1;
        }
        if end == start {
            return None;
        }
        // Regex would prefer the longest valid fraction; >9 digits means
        // the tail won't match the zone/end anchors, handled by callers
        // (matchEntire). Take up to 9 here; callers check the remainder.
        let frac = std::str::from_utf8(&bytes[start..end]).ok()?;
        // Kotlin: padEnd(3, '0').take(3)
        let mut padded = frac.to_string();
        while padded.len() < 3 {
            padded.push('0');
        }
        padded.truncate(3);
        millisecond = padded.parse().ok()?;
        consumed = end;
    }
    Some((
        DateTimeComponents {
            year,
            month,
            day,
            hour,
            minute,
            second,
            millisecond,
        },
        consumed,
    ))
}

/// Ports `parseZonedIsoDateTimeToEpochMs`.
pub fn parse_zoned_iso_datetime_to_epoch_ms(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    let bytes = trimmed.as_bytes();
    let (components, consumed) = parse_datetime_prefix(bytes)?;
    let offset_text = std::str::from_utf8(bytes.get(consumed..)?).ok()?;
    let offset_ms = parse_offset_ms(offset_text)?;
    Some(components.to_utc_epoch_ms() - offset_ms)
}

/// Ports `parseOffsetMs` including the zoned regex's shape
/// (`Z` or `[+-]\d{2}:?\d{2}` — at most one colon, after the hours).
fn parse_offset_ms(value: &str) -> Option<i64> {
    if value == "Z" {
        return Some(0);
    }
    let b = value.as_bytes();
    if b.len() != 5 && b.len() != 6 {
        return None;
    }
    let sign = match b[0] {
        b'+' => 1i64,
        b'-' => -1i64,
        _ => return None,
    };
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let s = value.get(range)?;
        if s.bytes().all(is_ascii_digit) {
            s.parse().ok()
        } else {
            None
        }
    };
    let hours = digits(1..3)?;
    if hours > 23 {
        return None;
    }
    let minutes = if b.len() == 6 {
        if b[3] != b':' {
            return None;
        }
        digits(4..6)?
    } else {
        digits(3..5)?
    };
    if minutes > 59 {
        return None;
    }
    Some(sign * (hours * MILLIS_PER_HOUR + minutes * MILLIS_PER_MINUTE))
}

/// Ports `parseLocalIsoDateTimeToEpochMs` (zone-less → viewer zone via callback).
fn parse_local_iso_datetime_to_epoch_ms(
    value: &str,
    local_datetime_to_epoch_ms: LocalDateTimeToEpochMs,
) -> Option<i64> {
    let bytes = value.as_bytes();
    let (components, consumed) = parse_datetime_prefix(bytes)?;
    if consumed != bytes.len() {
        return None;
    }
    local_datetime_to_epoch_ms(&components.normalized_local_date_time())
}

/// First embedded `yyyy-MM-dd` not flanked by digits (regex
/// `(?<!\d)\d{4}-\d{2}-\d{2}(?!\d)`), validated as a calendar date.
/// Only the first textual match is considered (Kotlin `find(...)?.let(...)`).
fn embedded_iso_calendar_date(value: &str) -> Option<String> {
    let b = value.as_bytes();
    let mut i = 0usize;
    while i + 10 <= b.len() {
        let shape = b[i + 4] == b'-'
            && b[i + 7] == b'-'
            && [0..4, 5..7, 8..10]
                .iter()
                .all(|r| b[i + r.start..i + r.end].iter().all(|x| is_ascii_digit(*x)));
        if shape {
            let prev_ok = i == 0 || !is_ascii_digit(b[i - 1]);
            let next_ok = i + 10 >= b.len() || !is_ascii_digit(b[i + 10]);
            if prev_ok && next_ok {
                return parse_iso_calendar_date(Some(&value[i..i + 10]));
            }
        }
        i += 1;
    }
    None
}

fn trimmed_nonempty(raw: Option<&str>) -> Option<&str> {
    let value = raw?.trim();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Ports `parseEpisodeReleaseLocalDate`.
pub fn parse_episode_release_local_date(
    raw: Option<&str>,
    ctx: &ReleaseContext,
) -> Option<String> {
    let value = trimmed_nonempty(raw)?;
    if let Some(date) = parse_iso_calendar_date(Some(value)) {
        return Some(date);
    }
    if let Some(epoch_ms) = parse_zoned_iso_datetime_to_epoch_ms(value) {
        return (ctx.local_date_at)(epoch_ms);
    }
    if parse_local_iso_datetime_to_epoch_ms(value, ctx.local_datetime_to_epoch_ms).is_some() {
        return parse_iso_calendar_date(value.get(..10));
    }
    embedded_iso_calendar_date(value)
}

/// Ports `parseEpisodeReleaseEpochMs`.
pub fn parse_episode_release_epoch_ms(
    raw: Option<&str>,
    ctx: &ReleaseContext,
) -> Option<i64> {
    let value = trimmed_nonempty(raw)?;
    if let Some(epoch_ms) = parse_zoned_iso_datetime_to_epoch_ms(value) {
        return Some(epoch_ms);
    }
    if let Some(epoch_ms) = parse_local_iso_datetime_to_epoch_ms(value, ctx.local_datetime_to_epoch_ms) {
        return Some(epoch_ms);
    }
    if let Some(date) = parse_iso_calendar_date(Some(value)) {
        return Some(iso_epoch_day_of_date(&date) * MILLIS_PER_DAY);
    }
    embedded_iso_calendar_date(value)
        .map(|date| iso_epoch_day_of_date(&date) * MILLIS_PER_DAY)
}

/// Ports `isEpisodeReleaseAired`.
pub fn is_episode_release_aired(raw: Option<&str>, ctx: &ReleaseContext) -> Option<bool> {
    parse_episode_release_epoch_ms(raw, ctx).map(|release| release <= ctx.now_epoch_ms)
}

/// Ports `daysUntilEpisodeRelease`.
pub fn days_until_episode_release(
    today_iso_date: &str,
    released_date: Option<&str>,
    ctx: &ReleaseContext,
) -> Option<i64> {
    let start = parse_iso_calendar_date(Some(today_iso_date.trim()))?;
    let target = parse_episode_release_local_date(released_date, ctx)?;
    Some(iso_epoch_day_of_date(&target) - iso_epoch_day_of_date(&start))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc_ctx(today: &str, now: i64) -> ReleaseContext<'static> {
        ReleaseContext::utc(today, now)
    }

    #[test]
    fn calendar_date_validation() {
        assert_eq!(parse_iso_calendar_date(Some("2024-02-29")).as_deref(), Some("2024-02-29"));
        assert_eq!(parse_iso_calendar_date(Some("2023-02-29")), None); // not a leap year
        assert_eq!(parse_iso_calendar_date(Some("2024-13-01")), None);
        assert_eq!(parse_iso_calendar_date(Some("2024-1-01")), None);
        assert_eq!(parse_iso_calendar_date(Some(" 2024-01-05 ")).as_deref(), Some("2024-01-05"));
        assert_eq!(parse_iso_calendar_date(None), None);
    }

    #[test]
    fn epoch_day_known_values() {
        assert_eq!(iso_epoch_day(1970, 1, 1), 0);
        assert_eq!(iso_epoch_day(1970, 1, 2), 1);
        assert_eq!(iso_epoch_day(2000, 1, 1), 10_957);
        assert_eq!(format_iso_date(0), "1970-01-01");
        assert_eq!(format_iso_date(10_957), "2000-01-01");
        assert_eq!(civil_from_epoch_day(iso_epoch_day(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(civil_from_epoch_day(iso_epoch_day(1900, 3, 1)), (1900, 3, 1));
    }

    #[test]
    fn zoned_and_local_parsing() {
        // 2024-01-01T00:00:00Z = 1704067200000
        assert_eq!(parse_zoned_iso_datetime_to_epoch_ms("2024-01-01T00:00:00Z"), Some(1_704_067_200_000));
        assert_eq!(parse_zoned_iso_datetime_to_epoch_ms("2024-01-01T01:00:00+01:00"), Some(1_704_067_200_000));
        assert_eq!(parse_zoned_iso_datetime_to_epoch_ms("2024-01-01T00:00:00.5Z"), Some(1_704_067_200_500));
        assert_eq!(parse_zoned_iso_datetime_to_epoch_ms("2024-01-01T00:00:00"), None); // no zone
        assert_eq!(parse_zoned_iso_datetime_to_epoch_ms("2024-02-30T00:00:00Z"), None);
        let ctx = utc_ctx("2024-01-01", 0);
        // Zone-less interpreted in (UTC) viewer zone:
        assert_eq!(
            parse_episode_release_epoch_ms(Some("2024-01-01T00:00:00"), &ctx),
            Some(1_704_067_200_000)
        );
        // Plain date = UTC midnight:
        assert_eq!(parse_episode_release_epoch_ms(Some("2024-01-01"), &ctx), Some(1_704_067_200_000));
        // Embedded:
        assert_eq!(
            parse_episode_release_local_date(Some("Released 2024-03-05 soon"), &ctx).as_deref(),
            Some("2024-03-05")
        );
        // Aired comparison:
        assert_eq!(is_episode_release_aired(Some("2024-01-01"), &utc_ctx("2024-01-02", 1_704_067_200_000)), Some(true));
        assert_eq!(is_episode_release_aired(Some("2024-01-02"), &utc_ctx("2024-01-01", 1_704_067_200_000)), Some(false));
        assert_eq!(is_episode_release_aired(Some("nonsense"), &ctx), None);
        // Days until:
        assert_eq!(days_until_episode_release("2024-01-01", Some("2024-01-08"), &ctx), Some(7));
        assert_eq!(days_until_episode_release("2024-01-08", Some("2024-01-01"), &ctx), Some(-7));
        assert_eq!(days_until_episode_release("bogus", Some("2024-01-01"), &ctx), None);
    }
}
