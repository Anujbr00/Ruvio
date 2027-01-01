//! Watching domain records. Ports `features/watching/domain/WatchingModels.kt`
//! and the sync DTOs in `features/watching/sync/ProgressSyncAdapter.kt`.
//!
//! The primary-action label is deliberately absent (Phase 3 Q5-A):
//! Ruvio returns an action *kind*; localized wording is shell/UI.

use serde::{Deserialize, Serialize};

/// Ports `WatchingContentRef`. `type` is the media type string.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WatchingContentRef {
    #[serde(rename = "type")]
    pub media_type: String,
    pub id: String,
}

impl WatchingContentRef {
    pub fn new(media_type: &str, id: &str) -> Self {
        Self {
            media_type: media_type.to_string(),
            id: id.to_string(),
        }
    }
}

/// Ports `WatchingEpisodeRef`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchingEpisodeRef {
    pub content: WatchingContentRef,
    #[serde(default, rename = "seasonNumber", skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i64>,
    #[serde(default, rename = "episodeNumber", skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i64>,
}

/// Ports `WatchingWatchedRecord`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchingWatchedRecord {
    pub content: WatchingContentRef,
    #[serde(default, rename = "seasonNumber", skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i64>,
    #[serde(default, rename = "episodeNumber", skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i64>,
    #[serde(rename = "markedAtEpochMs")]
    pub marked_at_epoch_ms: i64,
}

/// Ports `WatchingProgressRecord`. `identity_key` is the resolved
/// progress key (Kotlin default: the record's `videoId`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchingProgressRecord {
    pub content: WatchingContentRef,
    #[serde(rename = "videoId")]
    pub video_id: String,
    #[serde(default, rename = "seasonNumber", skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i64>,
    #[serde(default, rename = "episodeNumber", skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i64>,
    #[serde(rename = "lastUpdatedEpochMs")]
    pub last_updated_epoch_ms: i64,
    #[serde(default, rename = "lastPositionMs")]
    pub last_position_ms: i64,
    #[serde(default, rename = "isCompleted")]
    pub is_completed: bool,
    #[serde(default, rename = "episodeTitle", skip_serializing_if = "Option::is_none")]
    pub episode_title: Option<String>,
    #[serde(default, rename = "episodeThumbnail", skip_serializing_if = "Option::is_none")]
    pub episode_thumbnail: Option<String>,
    #[serde(default, rename = "identityKey")]
    pub identity_key: String,
}

/// Ports `WatchingReleasedEpisode`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchingReleasedEpisode {
    #[serde(rename = "videoId")]
    pub video_id: String,
    #[serde(default, rename = "seasonNumber", skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i64>,
    #[serde(default, rename = "episodeNumber", skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, rename = "releasedDate", skip_serializing_if = "Option::is_none")]
    pub released_date: Option<String>,
    #[serde(default = "default_true")]
    pub available: bool,
}

fn default_true() -> bool {
    true
}

impl WatchingReleasedEpisode {
    pub fn new_unavailable(video_id: &str, season_number: Option<i64>, episode_number: Option<i64>) -> Self {
        Self {
            video_id: video_id.to_string(),
            season_number,
            episode_number,
            available: false,
            ..Default::default()
        }
    }
}

/// Ports `WatchingCompletedEpisode`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WatchingCompletedEpisode {
    #[serde(rename = "seasonNumber")]
    pub season_number: i64,
    #[serde(rename = "episodeNumber")]
    pub episode_number: i64,
    #[serde(rename = "markedAtEpochMs")]
    pub marked_at_epoch_ms: i64,
}

/// Primary-action kind (Phase 3 Q5-A replaces Kotlin's localized
/// `label` string; see docs/phase3-design.md Appendix A Q5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WatchingActionKind {
    #[default]
    Play,
    Resume,
    UpNext,
    WatchAgain,
}

/// Ports `WatchingSeriesPrimaryAction` minus `label` (Q5-A).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchingSeriesPrimaryAction {
    pub kind: WatchingActionKind,
    #[serde(rename = "videoId")]
    pub video_id: String,
    #[serde(default, rename = "seasonNumber", skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i64>,
    #[serde(default, rename = "episodeNumber", skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i64>,
    #[serde(default, rename = "episodeTitle", skip_serializing_if = "Option::is_none")]
    pub episode_title: Option<String>,
    #[serde(default, rename = "episodeThumbnail", skip_serializing_if = "Option::is_none")]
    pub episode_thumbnail: Option<String>,
    #[serde(default, rename = "resumePositionMs", skip_serializing_if = "Option::is_none")]
    pub resume_position_ms: Option<i64>,
    /// True when the action restarts a finished series (Kotlin doc:
    /// Continue Watching must not treat it as a next episode).
    #[serde(default, rename = "isWatchAgain")]
    pub is_watch_again: bool,
}

/// Ports `ProgressSyncRecord` (watching/sync/ProgressSyncAdapter.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ProgressSyncRecord {
    #[serde(rename = "contentId")]
    pub content_id: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    #[serde(rename = "videoId")]
    pub video_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub duration: i64,
    #[serde(default, rename = "lastWatched")]
    pub last_watched: i64,
    #[serde(default, rename = "progressKey")]
    pub progress_key: String,
}

/// Ports `ProgressDeltaEvent` (watching/sync/ProgressSyncAdapter.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ProgressDeltaEvent {
    #[serde(rename = "eventId")]
    pub event_id: i64,
    pub operation: String,
    #[serde(rename = "progressKey")]
    pub progress_key: String,
    #[serde(default, rename = "contentId")]
    pub content_id: String,
    #[serde(default, rename = "contentType")]
    pub content_type: String,
    #[serde(default, rename = "videoId")]
    pub video_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub duration: i64,
    #[serde(default, rename = "lastWatched")]
    pub last_watched: i64,
}
