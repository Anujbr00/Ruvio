//! Watched-item key/alias/timestamp rules. Ports the pure helpers in
//! `features/watched/WatchedModels.kt`.

use crate::release_dates::parse_zoned_iso_datetime_to_epoch_ms;
use ruvio_models::WatchedItem;

const COMPACT_TIMESTAMP_MIN: i64 = 19_000_101_000_000;
const COMPACT_TIMESTAMP_MAX: i64 = 29_991_231_235_959;

/// Ports `normalizeWatchedMarkedAtEpochMs`: legacy compact
/// `yyyyMMddHHmmss` timestamps (e.g. from Trakt history) are converted
/// to epoch ms; anything out of range or invalid is returned unchanged.
pub fn normalize_watched_marked_at(value: i64) -> i64 {
    if !(COMPACT_TIMESTAMP_MIN..=COMPACT_TIMESTAMP_MAX).contains(&value) {
        return value;
    }
    let raw = format!("{value:014}");
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        raw.get(range).and_then(|s| s.parse().ok())
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(0..4),
        digits(4..6),
        digits(6..8),
        digits(8..10),
        digits(10..12),
        digits(12..14),
    ) else {
        return value;
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return value;
    }
    let iso = format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    );
    parse_zoned_iso_datetime_to_epoch_ms(&iso).unwrap_or(value)
}

/// Ports `WatchedItem.normalizedMarkedAt()`.
pub fn normalized_marked_at(item: &WatchedItem) -> WatchedItem {
    let normalized = normalize_watched_marked_at(item.marked_at_epoch_ms);
    if normalized == item.marked_at_epoch_ms {
        item.clone()
    } else {
        let mut out = item.clone();
        out.marked_at_epoch_ms = normalized;
        out
    }
}

/// Ports `watchedItemTypeAliases` (order preserved; the fallback keeps
/// the trimmed original casing, exactly like Kotlin).
pub fn watched_item_type_aliases(media_type: &str) -> Vec<String> {
    match media_type.trim().to_lowercase().as_str() {
        "movie" | "film" => vec!["movie".to_string(), "film".to_string()],
        "series" | "show" | "tv" | "tvshow" | "anime" => vec![
            "series".to_string(),
            "show".to_string(),
            "tv".to_string(),
            "tvshow".to_string(),
            "anime".to_string(),
        ],
        _ => vec![media_type.trim().to_string()],
    }
}

/// Ports `watchedItemKeys`: one `type:id:s:e` key per alias, in alias order.
pub fn watched_item_keys(
    media_type: &str,
    id: &str,
    season: Option<i64>,
    episode: Option<i64>,
) -> Vec<String> {
    watched_item_type_aliases(media_type)
        .iter()
        .map(|alias| ruvio_models::watched_key(alias, id, season, episode))
        .collect()
}

/// Ports `watchedItemKey`.
pub fn watched_item_key(
    media_type: &str,
    id: &str,
    season: Option<i64>,
    episode: Option<i64>,
) -> String {
    ruvio_models::watched_key(media_type, id, season, episode)
}
