//! Presentation formatting helpers shared by every shell.
//! Mirrors the small text derivations Compose screens do inline
//! (runtime labels, season/episode chips, remaining-time, sizes).

/// 45 → "45m", 60 → "1h", 142 → "2h 22m", 0/negative → "".
pub fn format_runtime_minutes(minutes: i64) -> String {
    if minutes <= 0 {
        return String::new();
    }
    let h = minutes / 60;
    let m = minutes % 60;
    match (h, m) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

/// Milliseconds → "m:ss" or "h:mm:ss" (player clock style).
pub fn format_clock_ms(ms: i64) -> String {
    if ms <= 0 {
        return "0:00".to_string();
    }
    let total_secs = ms / 1000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Binary-style file size ("1.4 GB", "812 MB", "512 KB").
pub fn format_bytes(bytes: i64) -> String {
    if bytes < 0 {
        return String::new();
    }
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// 0.632 → "63%" (clamped).
pub fn format_percent(fraction: f64) -> String {
    let pct = (fraction.clamp(0.0, 1.0) * 100.0).round() as i64;
    format!("{pct}%")
}

/// (season, episode) → "S01 · E02"; either side may be missing.
pub fn episode_label(season: Option<i64>, episode: Option<i64>) -> String {
    match (season, episode) {
        (Some(s), Some(e)) => format!("S{s:02} · E{e:02}"),
        (Some(s), None) => format!("S{s:02}"),
        (None, Some(e)) => format!("E{e:02}"),
        (None, None) => String::new(),
    }
}

/// One-or-two-letter avatar monogram ("Ada Lovelace" → "AL").
pub fn initials(name: &str) -> String {
    let mut out = String::new();
    for word in name.split_whitespace() {
        if let Some(c) = word.chars().next() {
            out.push(c.to_ascii_uppercase());
            if out.len() >= 2 {
                break;
            }
        }
    }
    if out.is_empty() {
        "?".to_string()
    } else {
        out
    }
}

/// First 4-digit year in a string (releaseInfo is "2024" or "2024-2025"…).
pub fn first_year(text: &str) -> Option<i64> {
    let digits: String = text.chars().map(|c| if c.is_ascii_digit() { c } else { ' ' }).collect();
    for token in digits.split_whitespace() {
        if token.len() == 4 {
            if let Ok(year) = token.parse::<i64>() {
                if (1900..=2100).contains(&year) {
                    return Some(year);
                }
            }
        }
    }
    None
}

/// "2011" or "2011–2024" from releaseInfo + optional ISO last-air date,
/// matching the details-screen year-range display.
pub fn year_range(release_info: Option<&str>, last_air_date: Option<&str>) -> String {
    let first = release_info.and_then(first_year);
    let last = last_air_date.and_then(first_year);
    match (first, last) {
        (Some(f), Some(l)) if l > f => format!("{f}–{l}"),
        (Some(f), _) => f.to_string(),
        (None, Some(l)) => l.to_string(),
        (None, None) => release_info.unwrap_or("").to_string(),
    }
}

/// Truncate to `max` chars with an ellipsis when shortened.
pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let keep = max.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format_runtime_minutes(142), "2h 22m");
        assert_eq!(format_runtime_minutes(60), "1h");
        assert_eq!(format_clock_ms(3_723_000), "1:02:03");
        assert_eq!(format_clock_ms(125_000), "2:05");
        assert_eq!(format_bytes(1_500_000_000), "1.4 GB");
        assert_eq!(format_percent(0.632), "63%");
        assert_eq!(episode_label(Some(1), Some(2)), "S01 · E02");
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(year_range(Some("2011"), Some("2019-05-01")), "2011–2019");
        assert_eq!(truncate("abcdef", 4), "abc…");
    }
}
