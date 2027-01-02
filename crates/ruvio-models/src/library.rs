//! Library, watched and watch-progress models.
//! Ports: `features/library/LibraryModels.kt`, `features/watched/WatchedModels.kt`,
//! `features/watching/domain/*`, `features/watchprogress/WatchProgressModels.kt`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::media::PosterShape;
use crate::tracking::{TrackingAttribution, TrackingListStatus};

pub const WATCH_PROGRESS_COMPLETION_PERCENT_THRESHOLD: f64 = 90.0;
pub const WATCH_PROGRESS_SOURCE_LOCAL: &str = "local";
pub const WATCH_PROGRESS_SOURCE_TRAKT_PLAYBACK: &str = "trakt_playback";
pub const WATCH_PROGRESS_SOURCE_TRAKT_HISTORY: &str = "trakt_history";
pub const WATCH_PROGRESS_SOURCE_TRAKT_SHOW_PROGRESS: &str = "trakt_show_progress";
pub const WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK: &str = "simkl_playback";
pub const WATCH_PROGRESS_SOURCE_MDBLIST_PLAYBACK: &str = "mdblist_playback";

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LibraryItem {
    pub id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "releaseInfo")]
    pub release_info: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbRating")]
    pub imdb_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(default, rename = "posterShape")]
    pub poster_shape: PosterShape,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "addonBaseUrl")]
    pub addon_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty", rename = "listKeys")]
    pub list_keys: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "traktRank")]
    pub trakt_rank: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "listRanks")]
    pub list_ranks: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imdbId")]
    pub imdb_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "tmdbId")]
    pub tmdb_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "traktId")]
    pub trakt_id: Option<i64>,
    /// Original media category from the tracking provider (e.g. "anime").
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "mediaCategory")]
    pub media_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rawPosterUrl")]
    pub raw_poster_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "landscapePoster")]
    pub landscape_poster: Option<String>,
    #[serde(default, rename = "trackingProviderId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_id: Option<String>,
    #[serde(default, rename = "trackingProviderItemId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_item_id: Option<String>,
    #[serde(default, rename = "trackingSourceUrl", skip_serializing_if = "Option::is_none")]
    pub tracking_source_url: Option<String>,
    /// Unknown fields preserved verbatim across decode→encode
    /// round-trips (Phase 3 payload rule — never drop data written
    /// by a newer build).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "savedAtEpochMs")]
    pub saved_at_epoch_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TrackingListStatus>,
    #[serde(default, rename = "statusUpdatedAt")]
    pub status_updated_at_epoch_ms: i64,
}

impl LibraryItem {
    pub fn effective_status(&self) -> TrackingListStatus {
        self.status.unwrap_or(TrackingListStatus::PlanToWatch)
    }
    pub fn tracking_content_id(&self) -> &str {
        &self.id
    }
    pub fn attribution(&self) -> TrackingAttribution {
        TrackingAttribution {
            provider_id: self.tracking_provider_id.clone(),
            provider_item_id: self.tracking_provider_item_id.clone(),
            source_url: self.tracking_source_url.clone(),
        }
    }
    /// Ports `LibraryItem.toLibrarySyncKey` (sync/LibrarySyncAdapter.kt).
    pub fn to_library_sync_key(&self) -> LibrarySyncKey {
        LibrarySyncKey {
            content_id: self.id.clone(),
            content_type: self.media_type.clone(),
        }
    }
}

/// Ports `LibrarySyncKey` (features/library/sync/LibrarySyncAdapter.kt);
/// wire names are the Kotlin `@SerialName`s.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LibrarySyncKey {
    #[serde(rename = "content_id")]
    pub content_id: String,
    #[serde(rename = "content_type")]
    pub content_type: String,
}

/// Ports `LibraryStatusChange` (LibraryModels.kt).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryStatusChange {
    #[serde(rename = "contentId")]
    pub content_id: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    pub status: TrackingListStatus,
    #[serde(rename = "statusUpdatedAt")]
    pub status_updated_at_epoch_ms: i64,
}

/// Ports `LibrarySection` (LibraryModels.kt).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibrarySection {
    #[serde(rename = "type")]
    pub media_type: String,
    #[serde(rename = "displayTitle")]
    pub display_title: String,
    pub items: Vec<LibraryItem>,
}

/// Ports `LibraryDeltaEvent` (features/library/sync/LibrarySyncAdapter.kt).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryDeltaEvent {
    #[serde(rename = "eventId")]
    pub event_id: i64,
    pub operation: String,
    pub item: LibraryItem,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchedItem {
    pub id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "releaseInfo")]
    pub release_info: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "videoId")]
    pub video_id: Option<String>,
    #[serde(default, rename = "trackingProviderId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_id: Option<String>,
    #[serde(default, rename = "trackingProviderItemId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_item_id: Option<String>,
    #[serde(default, rename = "trackingSourceUrl", skip_serializing_if = "Option::is_none")]
    pub tracking_source_url: Option<String>,
    /// Unknown fields preserved verbatim (see `LibraryItem::extra`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "markedAtEpochMs")]
    pub marked_at_epoch_ms: i64,
}

impl WatchedItem {
    pub fn is_episode(&self) -> bool {
        self.season.is_some() && self.episode.is_some()
    }
    pub fn tracking_content_id(&self) -> &str {
        &self.id
    }
    pub fn attribution(&self) -> TrackingAttribution {
        TrackingAttribution {
            provider_id: self.tracking_provider_id.clone(),
            provider_item_id: self.tracking_provider_item_id.clone(),
            source_url: self.tracking_source_url.clone(),
        }
    }
}

/// Key used to match watched state: always `type:id:s:e`, each
/// coordinate defaulting to -1, type/id trimmed. Mirrors
/// `watching/domain/WatchingPolicies.kt:watchedKey` (Phase 3 D1;
/// no persisted bare `type:id` watched keys exist — see
/// docs/phase3-design.md §6.3).
pub fn watched_key(media_type: &str, id: &str, season: Option<i64>, episode: Option<i64>) -> String {
    format!(
        "{}:{}:{}:{}",
        media_type.trim(),
        id.trim(),
        season.unwrap_or(-1),
        episode.unwrap_or(-1)
    )
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchProgressEntry {
    #[serde(rename = "contentType")]
    pub content_type: String,
    #[serde(rename = "parentMetaId")]
    pub parent_meta_id: String,
    #[serde(rename = "parentMetaType")]
    pub parent_meta_type: String,
    #[serde(rename = "videoId")]
    pub video_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "seasonNumber")]
    pub season_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "episodeNumber")]
    pub episode_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "episodeTitle")]
    pub episode_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "episodeThumbnail")]
    pub episode_thumbnail: Option<String>,
    #[serde(rename = "lastPositionMs")]
    pub last_position_ms: i64,
    #[serde(rename = "durationMs")]
    pub duration_ms: i64,
    #[serde(rename = "lastUpdatedEpochMs")]
    pub last_updated_epoch_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "providerName")]
    pub provider_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "providerAddonId")]
    pub provider_addon_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "lastStreamTitle")]
    pub last_stream_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "lastStreamSubtitle")]
    pub last_stream_subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "pauseDescription")]
    pub pause_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "lastSourceUrl")]
    pub last_source_url: Option<String>,
    #[serde(default, rename = "isCompleted")]
    pub is_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "progressPercent")]
    pub progress_percent: Option<f64>,
    /// Credits marker fraction when the app knew one (see Kotlin doc).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "completionFraction")]
    pub completion_fraction: Option<f64>,
    #[serde(default = "default_local_source", rename = "source")]
    pub source: String,
    #[serde(default, rename = "trackingProviderId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_id: Option<String>,
    #[serde(default, rename = "trackingProviderItemId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_item_id: Option<String>,
    #[serde(default, rename = "trackingSourceUrl", skip_serializing_if = "Option::is_none")]
    pub tracking_source_url: Option<String>,
    /// Unknown fields preserved verbatim (see `LibraryItem::extra`).
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
    /// Stable server/storage identity. `videoId` remains the playback identity.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "progressKey")]
    pub progress_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty", rename = "excludedNextUpSeasons")]
    pub excluded_next_up_seasons: BTreeSet<i64>,
}

fn default_local_source() -> String {
    WATCH_PROGRESS_SOURCE_LOCAL.to_string()
}

impl WatchProgressEntry {
    pub fn normalized_progress_percent(&self) -> Option<f64> {
        self.progress_percent.map(|p| p.clamp(0.0, 100.0))
    }

    pub fn is_provider_playback_position(&self) -> bool {
        self.source == WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK
            || self.source == WATCH_PROGRESS_SOURCE_MDBLIST_PLAYBACK
    }

    fn is_completed_by_position(&self) -> bool {
        if let Some(p) = self.normalized_progress_percent() {
            if p >= WATCH_PROGRESS_COMPLETION_PERCENT_THRESHOLD {
                return true;
            }
        }
        if self.duration_ms <= 0 {
            return false;
        }
        is_watch_progress_complete(
            self.last_position_ms,
            self.duration_ms,
            false,
            self.completion_fraction,
        )
    }

    pub fn is_effectively_completed(&self) -> bool {
        self.is_completed || (!self.is_provider_playback_position() && self.is_completed_by_position())
    }

    pub fn progress_fraction(&self) -> f64 {
        if let Some(p) = self.normalized_progress_percent() {
            return (p / 100.0).clamp(0.0, 1.0);
        }
        if self.duration_ms > 0 {
            (self.last_position_ms as f64 / self.duration_ms as f64).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn is_episode(&self) -> bool {
        self.season_number.is_some() && self.episode_number.is_some()
    }

    pub fn is_resumable(&self) -> bool {
        !self.is_effectively_completed()
    }

    pub fn tracking_content_id(&self) -> &str {
        &self.parent_meta_id
    }

    pub fn attribution(&self) -> TrackingAttribution {
        TrackingAttribution {
            provider_id: self.tracking_provider_id.clone(),
            provider_item_id: self.tracking_provider_item_id.clone(),
            source_url: self.tracking_source_url.clone(),
        }
    }

    /// Ports `normalizedCompletion()` (WatchProgressModels.kt): clamp
    /// position at 0, set `isCompleted` to the effective value, backfill
    /// percent 100 only when completed with no duration and no explicit
    /// percent. Position is deliberately NOT rewritten to duration (a
    /// pulled 94% row must not oscillate 94↔100 across reloads).
    pub fn normalized_completion(&self) -> WatchProgressEntry {
        let completed = self.is_effectively_completed();
        let normalized_position_ms = self.last_position_ms.max(0);
        let normalized_percent = match self.normalized_progress_percent() {
            Some(p) => Some(p),
            None if completed && self.duration_ms <= 0 => Some(100.0),
            None => None,
        };
        if completed == self.is_completed
            && normalized_position_ms == self.last_position_ms
            && normalized_percent == self.progress_percent
        {
            self.clone()
        } else {
            let mut out = self.clone();
            out.last_position_ms = normalized_position_ms;
            out.is_completed = completed;
            out.progress_percent = normalized_percent;
            out
        }
    }

    /// Ports `resolveResumePosition(actualDurationMs)`
    /// (WatchProgressModels.kt).
    pub fn resolve_resume_position(&self, actual_duration_ms: i64) -> i64 {
        if actual_duration_ms <= 0 {
            return self.last_position_ms.max(0);
        }
        if self.duration_ms > 0 && self.last_position_ms > 0 {
            return self.last_position_ms.clamp(0, actual_duration_ms);
        }
        if let Some(percent) = self.normalized_progress_percent() {
            let fraction = (percent / 100.0).clamp(0.0, 1.0);
            return (actual_duration_ms as f64 * fraction) as i64;
        }
        self.last_position_ms.max(0)
    }
}

/// Durations below this are error/placeholder clips, not real
/// content (`MinRealContentDurationMs`, WatchingPolicies.kt).
pub const MIN_REAL_CONTENT_DURATION_MS: i64 = 121_000;
/// Minimum position for a playback to be stored
/// (`ProgressStoreThresholdMs`, WatchingPolicies.kt).
pub const PROGRESS_STORE_THRESHOLD_MS: i64 = 1_000;

/// `isShortPlaceholderDuration`: durations in `1 until 121_000` are
/// placeholders. Zero/negative durations are left to the normal path.
pub fn is_short_placeholder_duration(duration_ms: i64) -> bool {
    (1..MIN_REAL_CONTENT_DURATION_MS).contains(&duration_ms)
}

/// `shouldStoreProgress` (WatchingPolicies.kt): not a placeholder
/// and position at/after the 1 s store threshold.
pub fn should_store_progress(position_ms: i64, duration_ms: i64) -> bool {
    !is_short_placeholder_duration(duration_ms) && position_ms >= PROGRESS_STORE_THRESHOLD_MS
}

/// `completionFractionFor` (WatchingPolicies.kt): a finite percent
/// > 0 becomes a fraction, kept only when within `0.0..=1.0`;
/// anything else is `None` (the 90% rule decides).
pub fn completion_fraction_for(content_end_percent: Option<f64>) -> Option<f64> {
    let percent = content_end_percent?;
    if !percent.is_finite() || percent <= 0.0 {
        return None;
    }
    let fraction = percent / 100.0;
    if (0.0..=1.0).contains(&fraction) {
        Some(fraction)
    } else {
        None
    }
}

/// Completion rule from `watching/domain/WatchingPolicies.kt`
/// (`isProgressComplete`): placeholder durations are **never**
/// complete (even when ended); ended is complete; otherwise the
/// position fraction must reach the credits-marker fraction when
/// known, else 90%.
pub fn is_watch_progress_complete(
    position_ms: i64,
    duration_ms: i64,
    is_ended: bool,
    completion_fraction: Option<f64>,
) -> bool {
    if is_short_placeholder_duration(duration_ms) {
        return false;
    }
    if is_ended {
        return true;
    }
    if duration_ms <= 0 {
        return false;
    }
    let watched_fraction = position_ms as f64 / duration_ms as f64;
    watched_fraction >= completion_fraction.unwrap_or(0.90)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ContinueWatchingSectionStyle {
    #[default]
    Card,
    Wide,
    Poster,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ContinueWatchingSortMode {
    #[default]
    #[serde(rename = "DEFAULT")]
    Default,
    #[serde(rename = "STREAMING_STYLE")]
    StreamingStyle,
    #[serde(rename = "SPLIT_UPCOMING")]
    SplitUpcoming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ContinueWatchingClickAction {
    #[default]
    #[serde(rename = "STREAM")]
    Stream,
    #[serde(rename = "DETAILS")]
    Details,
    #[serde(rename = "DETAILS_FOR_UPCOMING")]
    DetailsForUpcoming,
}

// ---------- Stored payloads (Phase 3 step 1) ----------
//
// Field-for-field mirrors of the Kotlin persisted payloads so imported
// legacy data loads through the repositories (steps 2/3/5) and unknown
// fields survive decode→encode cycles (flatten `extra` catch-alls).

/// Ports `StoredLibraryPayload` (LibraryStoragePayload.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StoredLibraryPayload {
    #[serde(default)]
    pub items: Vec<LibraryItem>,
    #[serde(default, rename = "deltaCursorEventId")]
    pub delta_cursor_event_id: i64,
    #[serde(default, rename = "deltaInitialized")]
    pub delta_initialized: bool,
    #[serde(default, rename = "pendingUpsertKeys")]
    pub pending_upsert_keys: Vec<LibrarySyncKey>,
    #[serde(default, rename = "pendingDeleteKeys")]
    pub pending_delete_keys: Vec<LibrarySyncKey>,
    #[serde(default, rename = "snapshotVersion")]
    pub snapshot_version: i64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Ports `StoredWatchedPayload` (StoredWatchedPayload.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StoredWatchedPayload {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<WatchedItem>,
    #[serde(default, rename = "fullyWatchedSeriesKeys", skip_serializing_if = "BTreeSet::is_empty")]
    pub fully_watched_series_keys: BTreeSet<String>,
    #[serde(default, rename = "expandedSiblingKeys", skip_serializing_if = "BTreeSet::is_empty")]
    pub expanded_sibling_keys: BTreeSet<String>,
    #[serde(default, rename = "lastSuccessfulPushEpochMs", skip_serializing_if = "is_zero_i64")]
    pub last_successful_push_epoch_ms: i64,
    #[serde(default, rename = "deltaCursorEventId", skip_serializing_if = "is_zero_i64")]
    pub delta_cursor_event_id: i64,
    #[serde(default, rename = "deltaInitialized", skip_serializing_if = "is_false")]
    pub delta_initialized: bool,
    #[serde(default, rename = "dirtyWatchedKeys", skip_serializing_if = "BTreeSet::is_empty")]
    pub dirty_watched_keys: BTreeSet<String>,
    #[serde(default, rename = "providerPayloads", skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_payloads: BTreeMap<String, StoredProviderWatchedPayload>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Ports `StoredProviderWatchedPayload` (StoredWatchedPayload.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StoredProviderWatchedPayload {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<WatchedItem>,
    #[serde(default, rename = "itemGroups", skip_serializing_if = "Vec::is_empty")]
    pub item_groups: Vec<StoredWatchedItemGroup>,
    #[serde(default, rename = "fullyWatchedSeriesKeys", skip_serializing_if = "BTreeSet::is_empty")]
    pub fully_watched_series_keys: BTreeSet<String>,
    #[serde(default, rename = "extraWatchedKeys", skip_serializing_if = "BTreeSet::is_empty")]
    pub extra_watched_keys: BTreeSet<String>,
    #[serde(default, rename = "extraWatchedKeyGroups", skip_serializing_if = "Vec::is_empty")]
    pub extra_watched_key_groups: Vec<StoredWatchedAliasGroup>,
    #[serde(default, rename = "dirtyWatchedKeys", skip_serializing_if = "BTreeSet::is_empty")]
    pub dirty_watched_keys: BTreeSet<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Ports `StoredWatchedItemEntry` (StoredWatchedPayload.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StoredWatchedItemEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default, rename = "videoId", skip_serializing_if = "Option::is_none")]
    pub video_id: Option<String>,
    #[serde(default, rename = "markedAtEpochMs", skip_serializing_if = "is_zero_i64")]
    pub marked_at_epoch_ms: i64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Ports `StoredWatchedItemGroup` (StoredWatchedPayload.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StoredWatchedItemGroup {
    pub id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(default, rename = "releaseInfo", skip_serializing_if = "Option::is_none")]
    pub release_info: Option<String>,
    #[serde(default, rename = "trackingProviderId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_id: Option<String>,
    #[serde(default, rename = "trackingProviderItemId", skip_serializing_if = "Option::is_none")]
    pub tracking_provider_item_id: Option<String>,
    #[serde(default, rename = "trackingSourceUrl", skip_serializing_if = "Option::is_none")]
    pub tracking_source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<StoredWatchedItemEntry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Ports `StoredWatchedAliasGroup` (StoredWatchedPayload.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StoredWatchedAliasGroup {
    #[serde(rename = "type")]
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seasons: BTreeMap<i64, Vec<i64>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Ports `StoredWatchProgressPayload` (WatchProgressRules.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StoredWatchProgressPayload {
    #[serde(default)]
    pub entries: Vec<WatchProgressEntry>,
    #[serde(default, rename = "lastSuccessfulPushEpochMs")]
    pub last_successful_push_epoch_ms: i64,
    #[serde(default, rename = "deltaCursorEventId")]
    pub delta_cursor_event_id: i64,
    #[serde(default, rename = "deltaInitialized")]
    pub delta_initialized: bool,
    #[serde(default, rename = "dirtyProgressKeys")]
    pub dirty_progress_keys: BTreeSet<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[cfg(test)]
mod payload_roundtrip_tests {
    use super::*;
    use serde_json::{json, Value};

    fn value_of<T: Serialize>(v: &T) -> Value {
        serde_json::to_value(v).unwrap()
    }

    #[test]
    fn unknown_fields_survive_member_and_payload_round_trips() {
        // Member level: a future Kotlin field inside a progress entry.
        let entry: WatchProgressEntry = serde_json::from_value(json!({
            "contentType": "series", "parentMetaId": "tt1", "parentMetaType": "series",
            "videoId": "tt1:1:1", "title": "Show", "lastPositionMs": 500, "durationMs": 3600000,
            "lastUpdatedEpochMs": 42, "trackingProviderId": "trakt",
            "futureEntryField": {"nested": [1, 2]}
        }))
        .unwrap();
        let text = serde_json::to_string(&entry).unwrap();
        assert_eq!(text.matches("trackingProviderId").count(), 1, "attribution key emitted once: {text}");
        let back = value_of(&entry);
        assert_eq!(back["futureEntryField"], json!({"nested": [1, 2]}));
        assert_eq!(back["trackingProviderId"], json!("trakt"));

        // Payload level: unknown top-level + provider fields preserved.
        let payload: StoredWatchedPayload = serde_json::from_value(json!({
            "items": [{"id": "tt1", "type": "movie", "name": "M", "markedAtEpochMs": 7,
                        "futureItemField": true}],
            "fullyWatchedSeriesKeys": ["series:tt9:-1:-1"],
            "providerPayloads": {"trakt": {"items": [], "futureProviderField": "keep-me"}},
            "futurePayloadField": 123
        }))
        .unwrap();
        let back = value_of(&payload);
        assert_eq!(back["futurePayloadField"], json!(123));
        assert_eq!(back["items"][0]["futureItemField"], json!(true));
        assert_eq!(back["providerPayloads"]["trakt"]["futureProviderField"], json!("keep-me"));
        assert_eq!(back["fullyWatchedSeriesKeys"], json!(["series:tt9:-1:-1"]));
    }

    #[test]
    fn completion_and_store_rules_match_kotlin_boundaries() {
        // WatchingPolicies.kt: placeholder beats ended; 121_000 is real.
        assert!(!is_watch_progress_complete(59_000, 60_000, true, None));
        assert!(is_watch_progress_complete(121_000, 121_000, true, None));
        assert!(is_watch_progress_complete(10, 0, true, None));
        assert!(!is_watch_progress_complete(100, 0, false, None));
        // Store threshold: 999 vs 1000; placeholder never stored.
        assert!(!should_store_progress(999, 3_600_000));
        assert!(should_store_progress(1_000, 3_600_000));
        assert!(!should_store_progress(60_000, 60_000));
        // Credits fraction replaces the 90% rule: 88% is not complete
        // under the default 90%, but is complete at an 85% marker;
        // 84% is not complete at the 85% marker.
        assert!(!is_watch_progress_complete(3_168_000, 3_600_000, false, None));
        assert!(is_watch_progress_complete(3_168_000, 3_600_000, false, completion_fraction_for(Some(85.0))));
        assert!(!is_watch_progress_complete(3_024_000, 3_600_000, false, completion_fraction_for(Some(85.0))));
        // completionFractionFor filtering.
        assert_eq!(completion_fraction_for(Some(85.0)), Some(0.85));
        assert_eq!(completion_fraction_for(Some(0.0)), None);
        assert_eq!(completion_fraction_for(Some(150.0)), None);
        assert_eq!(completion_fraction_for(Some(f64::NAN)), None);
        assert_eq!(completion_fraction_for(None), None);
        // Watched key format (WatchingPolicies.kt:21-27).
        assert_eq!(watched_key("movie", "tt1", None, None), "movie:tt1:-1:-1");
        assert_eq!(watched_key(" series ", " abc ", Some(2), None), "series:abc:2:-1");
    }
}
