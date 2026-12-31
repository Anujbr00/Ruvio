//! Library domain logic (pure functions over ruvio-models).
//!
//! Ports: `features/library/*` (status rules, sorting), `features/watched/*`
//! (keys, compact timestamps), `features/watchprogress/*` (rules, resume),
//! `features/watching/domain/*` (continuity), `features/calendar/*`
//! (schedule), `features/shuffle/*`, `features/collection/*` (folder ops).

use std::collections::{BTreeMap, BTreeSet};

use ruvio_models::*;

// ---------- Watched timestamps (WatchedModels.kt) ----------

const COMPACT_MIN: i64 = 19_000_101_000_000;
const COMPACT_MAX: i64 = 29_991_231_235_959;

/// Legacy rows stored `yyyyMMddHHmmss` packed numbers; normalize to epoch ms.
pub fn normalize_watched_marked_at(value: i64) -> i64 {
    if !(COMPACT_MIN..=COMPACT_MAX).contains(&value) {
        return value;
    }
    let raw = format!("{value:014}");
    let parse = |range: std::ops::Range<usize>| raw[range].parse::<i64>().ok();
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        parse(0..4), parse(4..6), parse(6..8), parse(8..10), parse(10..12), parse(12..14),
    ) else {
        return value;
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return value;
    }
    let iso = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z");
    chrono::DateTime::parse_from_rfc3339(&iso).map(|dt| dt.timestamp_millis()).unwrap_or(value)
}

pub fn normalize_watched_item(mut item: WatchedItem) -> WatchedItem {
    item.marked_at_epoch_ms = normalize_watched_marked_at(item.marked_at_epoch_ms);
    item
}

// ---------- Watched keys (WatchedModels/WatchingDomain) ----------

pub fn watched_item_type_aliases(media_type: &str) -> BTreeSet<String> {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "movie" | "film" => &["movie", "film"][..],
        "series" | "show" | "tv" | "tvshow" | "anime" => &["series", "show", "tv", "tvshow", "anime"][..],
        _ => return [media_type.trim().to_string()].into_iter().collect(),
    }
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// All alias keys for an item (Kotlin `watchedItemKeys`).
pub fn watched_item_keys(media_type: &str, id: &str, season: Option<i64>, episode: Option<i64>) -> Vec<String> {
    watched_item_type_aliases(media_type)
        .iter()
        .map(|alias| watched_key(alias, id, season, episode))
        .collect()
}

pub fn watched_key_set(items: &[WatchedItem]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for item in items {
        for key in watched_item_keys(&item.media_type, &item.id, item.season, item.episode) {
            out.insert(key);
        }
        if let Some(video_id) = &item.video_id {
            out.insert(format!("{}:{video_id}", item.media_type));
        }
    }
    out
}

pub fn is_watched(keys: &BTreeSet<String>, media_type: &str, id: &str, season: Option<i64>, episode: Option<i64>) -> bool {
    watched_item_keys(media_type, id, season, episode).iter().any(|k| keys.contains(k))
}

// ---------- Watch progress rules (WatchProgressRules.kt) ----------

pub fn progress_key_of(entry: &WatchProgressEntry) -> String {
    entry
        .progress_key
        .clone()
        .unwrap_or_else(|| format!("{}:{}", entry.parent_meta_type, entry.video_id))
}

/// Dedupe by progress key keeping the newest row (newestByProgressKey).
pub fn newest_by_progress_key(entries: &[WatchProgressEntry]) -> BTreeMap<String, WatchProgressEntry> {
    let mut map: BTreeMap<String, WatchProgressEntry> = BTreeMap::new();
    for entry in entries {
        let key = progress_key_of(entry);
        match map.get(&key) {
            Some(existing) if existing.last_updated_epoch_ms > entry.last_updated_epoch_ms => {}
            _ => {
                map.insert(key, entry.clone());
            }
        }
    }
    map
}

pub fn is_series_like(media_type: &str) -> bool {
    matches!(media_type.trim().to_ascii_lowercase().as_str(), "series" | "show" | "tv" | "tvshow" | "anime")
}

/// Resume entry for a series: newest resumable row for the meta (or newest
/// row overall when all are completed, mirroring resumeEntryForSeries).
pub fn resume_entry_for_series<'a>(entries: &'a [WatchProgressEntry], meta_id: &str) -> Option<&'a WatchProgressEntry> {
    let normalized = meta_id.trim();
    if normalized.is_empty() {
        return None;
    }
    // Dedupe by reference (same newest-per-progress-key rule as
    // newest_by_progress_key) so the returned entry can borrow `entries`.
    let mut by_key: BTreeMap<String, &WatchProgressEntry> = BTreeMap::new();
    for entry in entries {
        let key = progress_key_of(entry);
        match by_key.get(&key) {
            Some(existing) if existing.last_updated_epoch_ms > entry.last_updated_epoch_ms => {}
            _ => {
                by_key.insert(key, entry);
            }
        }
    }
    let mut candidates: Vec<&WatchProgressEntry> = by_key
        .into_values()
        .filter(|e| e.parent_meta_id.trim() == normalized)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|e| std::cmp::Reverse(e.last_updated_epoch_ms));
    candidates
        .iter()
        .find(|e| e.is_resumable())
        .copied()
        .or_else(|| candidates.first().copied())
}

/// Continue Watching rows: resumable, deduped per series (newest episode),
/// sorted most-recent-first.
pub fn continue_watching(entries: &[WatchProgressEntry]) -> Vec<WatchProgressEntry> {
    let deduped = newest_by_progress_key(entries);
    let mut by_parent: BTreeMap<String, WatchProgressEntry> = BTreeMap::new();
    for entry in deduped.into_values() {
        if !entry.is_resumable() {
            continue;
        }
        let key = if is_series_like(&entry.parent_meta_type) {
            format!("series:{}", entry.parent_meta_id)
        } else {
            format!("{}:{}", entry.parent_meta_type, entry.video_id)
        };
        match by_parent.get(&key) {
            Some(existing) if existing.last_updated_epoch_ms > entry.last_updated_epoch_ms => {}
            _ => {
                by_parent.insert(key, entry);
            }
        }
    }
    let mut out: Vec<WatchProgressEntry> = by_parent.into_values().collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.last_updated_epoch_ms));
    out
}

/// Sort continue-watching per user-selected mode.
pub fn sort_continue_watching(entries: &mut [WatchProgressEntry], mode: ContinueWatchingSortMode) {
    match mode {
        ContinueWatchingSortMode::Default => {
            entries.sort_by_key(|e| std::cmp::Reverse(e.last_updated_epoch_ms));
        }
        ContinueWatchingSortMode::StreamingStyle => {
            // Series first (by recency), then movies (by recency).
            entries.sort_by(|a, b| {
                let rank = |e: &WatchProgressEntry| if is_series_like(&e.parent_meta_type) { 0 } else { 1 };
                rank(a).cmp(&rank(b)).then(b.last_updated_epoch_ms.cmp(&a.last_updated_epoch_ms))
            });
        }
        ContinueWatchingSortMode::SplitUpcoming => {
            entries.sort_by_key(|e| std::cmp::Reverse(e.last_updated_epoch_ms));
        }
    }
}

// ---------- Next-up continuity (watching/domain/SeriesContinuity.kt) ----------

#[derive(Debug, Clone, PartialEq)]
pub struct NextEpisode {
    pub video_id: String,
    pub season: i64,
    pub episode: i64,
    pub title: Option<String>,
    pub thumbnail: Option<String>,
}

fn released_epoch_ms(released: &str) -> Option<i64> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(released) {
        return Some(dt.timestamp_millis());
    }
    chrono::NaiveDate::parse_from_str(&released[..10.min(released.len())], "%Y-%m-%d")
        .ok()
        .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis())
}

/// First unwatched, already-aired episode after the watched set. Specials
/// (season 0) are skipped unless `include_specials`.
pub fn next_episode(
    details: &MetaDetails,
    watched_keys: &BTreeSet<String>,
    excluded_seasons: &BTreeSet<i64>,
    include_specials: bool,
    now_epoch_ms: i64,
) -> Option<NextEpisode> {
    let mut videos: Vec<&MetaVideo> = details
        .videos
        .iter()
        .filter(|v| v.season.is_some() && v.episode.is_some())
        .collect();
    videos.sort_by_key(|v| (v.season.unwrap_or(0), v.episode.unwrap_or(0)));
    for video in videos {
        let season = video.season.unwrap();
        let episode = video.episode.unwrap();
        if season == 0 && !include_specials {
            continue;
        }
        if excluded_seasons.contains(&season) {
            continue;
        }
        if let Some(released) = &video.released {
            if let Some(at) = released_epoch_ms(released) {
                if at > now_epoch_ms {
                    continue; // unaired
                }
            }
        }
        if is_watched(watched_keys, &details.media_type, &details.id, Some(season), Some(episode)) {
            continue;
        }
        // Also match by exact video id.
        if watched_keys.contains(&format!("{}:{}", details.media_type, video.id)) {
            continue;
        }
        return Some(NextEpisode {
            video_id: video.id.clone(),
            season,
            episode,
            title: video.title.clone(),
            thumbnail: video.thumbnail.clone(),
        });
    }
    None
}

// ---------- Library status rules (LibraryStatusRules.kt) ----------

/// Status a series gets when an episode is watched while it has none set.
pub fn status_on_episode_watched(current: Option<TrackingListStatus>) -> TrackingListStatus {
    match current {
        Some(TrackingListStatus::Completed) | Some(TrackingListStatus::Dropped) => current.unwrap(),
        _ => TrackingListStatus::Watching,
    }
}

pub fn status_on_mark_complete(_current: Option<TrackingListStatus>) -> TrackingListStatus {
    TrackingListStatus::Completed
}

// ---------- Calendar schedule (features/calendar) ----------

/// Group episodes by ISO air date (yyyy-MM-dd), ascending.
pub fn group_episodes_by_date(episodes: &[CalendarEpisode]) -> BTreeMap<String, Vec<CalendarEpisode>> {
    let mut map: BTreeMap<String, Vec<CalendarEpisode>> = BTreeMap::new();
    for ep in episodes {
        if let Some(date) = &ep.air_date {
            map.entry(date.clone()).or_default().push(ep.clone());
        }
    }
    map
}

/// Episodes airing in [from_epoch_ms, from + days).
pub fn upcoming_episodes(episodes: &[CalendarEpisode], from_epoch_ms: i64, days: i64) -> Vec<CalendarEpisode> {
    let to = from_epoch_ms + days * 86_400_000;
    episodes
        .iter()
        .filter(|ep| match &ep.air_date {
            Some(date) => released_epoch_ms(date).map(|at| (from_epoch_ms..to).contains(&at)).unwrap_or(false),
            None => false,
        })
        .cloned()
        .collect()
}

// ---------- Episode shuffle (features/shuffle) ----------

/// SplitMix64 — small deterministic RNG for shuffle picks (seeded by caller).
pub struct SeededRng(u64);

impl SeededRng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() % bound as u64) as usize
    }
}

/// Pick a random unwatched episode; optionally exclude seasons.
pub fn pick_random_episode(
    details: &MetaDetails,
    watched_keys: &BTreeSet<String>,
    excluded_seasons: &BTreeSet<i64>,
    rng: &mut SeededRng,
) -> Option<NextEpisode> {
    let candidates: Vec<&MetaVideo> = details
        .videos
        .iter()
        .filter(|v| {
            let (Some(season), Some(episode)) = (v.season, v.episode) else { return false };
            if season == 0 || excluded_seasons.contains(&season) {
                return false;
            }
            !is_watched(watched_keys, &details.media_type, &details.id, Some(season), Some(episode))
        })
        .collect();
    let picked = candidates.get(rng.below(candidates.len()))?;
    Some(NextEpisode {
        video_id: picked.id.clone(),
        season: picked.season.unwrap(),
        episode: picked.episode.unwrap(),
        title: picked.title.clone(),
        thumbnail: picked.thumbnail.clone(),
    })
}

// ---------- Collection folders (features/collection) ----------

pub fn folder_move(collection: &mut Collection, item_id: &str, target_folder_id: Option<&str>) {
    collection.items.retain(|i| i != item_id);
    for folder in collection.folders.iter_mut() {
        folder.item_ids.retain(|i| i != item_id);
    }
    match target_folder_id {
        Some(fid) => {
            if let Some(folder) = collection.folders.iter_mut().find(|f| f.id == fid) {
                if !folder.item_ids.iter().any(|i| i == item_id) {
                    folder.item_ids.push(item_id.to_string());
                }
            }
        }
        None => {
            if !collection.items.iter().any(|i| i == item_id) {
                collection.items.push(item_id.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(video: &str, pos: i64, dur: i64, updated: i64) -> WatchProgressEntry {
        WatchProgressEntry {
            content_type: "series".into(), parent_meta_id: "tt1".into(), parent_meta_type: "series".into(),
            video_id: video.into(), title: "Show".into(), logo: None, poster: None, background: None,
            season_number: Some(1), episode_number: Some(1), episode_title: None, episode_thumbnail: None,
            last_position_ms: pos, duration_ms: dur, last_updated_epoch_ms: updated,
            provider_name: None, provider_addon_id: None, last_stream_title: None, last_stream_subtitle: None,
            pause_description: None, is_completed: false, progress_percent: None, completion_fraction: None,
            source: WATCH_PROGRESS_SOURCE_LOCAL.into(), attribution: Default::default(),
            progress_key: None, excluded_next_up_seasons: Default::default(),
        }
    }

    #[test]
    fn compact_timestamp_decodes() {
        let out = normalize_watched_marked_at(20240615123045);
        assert_eq!(out, 1_718_454_645_000);
        assert_eq!(normalize_watched_marked_at(1_700_000_000_000), 1_700_000_000_000);
    }

    #[test]
    fn continue_watching_filters_completed() {
        let entries = vec![
            progress("e1", 95, 100, 300), // 95% >= 90% -> completed
            progress("e2", 50, 100, 200),
        ];
        let cw = continue_watching(&entries);
        assert_eq!(cw.len(), 1);
        assert_eq!(cw[0].video_id, "e2");
    }

    #[test]
    fn next_episode_skips_watched_and_specials() {
        let mut details = MetaDetails::default();
        details.id = "tt1".into();
        details.media_type = "series".into();
        details.videos = vec![
            MetaVideo { id: "s0e1".into(), season: Some(0), episode: Some(1), ..Default::default() },
            MetaVideo { id: "s1e1".into(), season: Some(1), episode: Some(1), ..Default::default() },
            MetaVideo { id: "s1e2".into(), season: Some(1), episode: Some(2), ..Default::default() },
        ];
        let watched: BTreeSet<String> = ["series:tt1:1:1".to_string()].into_iter().collect();
        let next = next_episode(&details, &watched, &Default::default(), false, i64::MAX).unwrap();
        assert_eq!(next.video_id, "s1e2");
    }
}
