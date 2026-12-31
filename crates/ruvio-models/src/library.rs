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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(flatten)]
    pub attribution: TrackingAttribution,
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
}

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryStatusChange {
    pub content_id: String,
    pub content_type: String,
    pub status: TrackingListStatus,
    pub status_updated_at_epoch_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(flatten)]
    pub attribution: TrackingAttribution,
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
}

/// Key used to match watched state: `type:id` for items, `type:id:s:e` for episodes.
pub fn watched_key(media_type: &str, id: &str, season: Option<i64>, episode: Option<i64>) -> String {
    match (season, episode) {
        (Some(s), Some(e)) => format!("{media_type}:{id}:{s}:{e}"),
        _ => format!("{media_type}:{id}"),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(default, rename = "isCompleted")]
    pub is_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "progressPercent")]
    pub progress_percent: Option<f64>,
    /// Credits marker fraction when the app knew one (see Kotlin doc).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "completionFraction")]
    pub completion_fraction: Option<f64>,
    #[serde(default = "default_local_source", rename = "source")]
    pub source: String,
    #[serde(flatten)]
    pub attribution: TrackingAttribution,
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
}

/// Completion rule from `features/watchprogress/WatchProgressRules.kt`:
/// finished when ended, at/after the credits marker, or past 90%.
pub fn is_watch_progress_complete(
    position_ms: i64,
    duration_ms: i64,
    is_ended: bool,
    completion_fraction: Option<f64>,
) -> bool {
    if is_ended {
        return true;
    }
    if duration_ms <= 0 || position_ms < 0 {
        return false;
    }
    if let Some(f) = completion_fraction {
        if f > 0.0 && f <= 1.0 {
            return (position_ms as f64 / duration_ms as f64) >= f;
        }
    }
    (position_ms as f64 / duration_ms as f64) * 100.0 >= WATCH_PROGRESS_COMPLETION_PERCENT_THRESHOLD
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContinueWatchingSectionStyle {
    Card,
    Wide,
    Poster,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContinueWatchingSortMode {
    #[serde(rename = "DEFAULT")]
    Default,
    #[serde(rename = "STREAMING_STYLE")]
    StreamingStyle,
    #[serde(rename = "SPLIT_UPCOMING")]
    SplitUpcoming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContinueWatchingClickAction {
    Stream,
    Details,
    DetailsForUpcoming,
}
