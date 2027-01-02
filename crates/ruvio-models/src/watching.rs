//! Watching domain records. Ports `features/watching/domain/WatchingModels.kt`
//! and the sync DTOs in `features/watching/sync/ProgressSyncAdapter.kt`.
//!
//! The primary-action label is deliberately absent (Phase 3 Q5-A):
//! Ruvio returns an action *kind*; localized wording is shell/UI.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::library::{
    ContinueWatchingClickAction, ContinueWatchingSectionStyle, ContinueWatchingSortMode,
};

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

/// Ports `WatchedDeltaEvent` (watching/sync/WatchedSyncAdapter.kt).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WatchedDeltaEvent {
    #[serde(rename = "eventId")]
    pub event_id: i64,
    pub operation: String,
    #[serde(rename = "contentId")]
    pub content_id: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<i64>,
    #[serde(default, rename = "watchedAt")]
    pub watched_at: i64,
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

// The ContinueWatching{SectionStyle,SortMode,ClickAction} enums
// live in `library.rs` (Phase 1): `ContinueWatchingSectionStyle`
// (WatchProgressModels.kt:22-26), `ContinueWatchingSortMode` (:29-33),
// `ContinueWatchingClickAction` (:36-40).

/// Ports `StoredContinueWatchingPreferences`
/// (ContinueWatchingPreferencesRepository.kt:13-31), the persisted
/// CW-preferences payload. Serial names match Kotlin exactly
/// (incl. the `@SerialName` snake_case fields); every field is
/// always emitted (`encodeDefaults`), missing fields decode to the
/// Kotlin defaults. Unknown fields are dropped on rewrite, exactly
/// as Kotlin's codec behaves (no `extra` retention for this store).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredContinueWatchingPreferences {
    #[serde(rename = "isVisible", default = "default_true")]
    pub is_visible: bool,
    #[serde(default)]
    pub style: ContinueWatchingSectionStyle,
    #[serde(rename = "upNextFromFurthestEpisode", default = "default_true")]
    pub up_next_from_furthest_episode: bool,
    #[serde(rename = "use_episode_thumbnails_in_cw", default = "default_true")]
    pub use_episode_thumbnails: bool,
    #[serde(rename = "show_unaired_next_up", default = "default_true")]
    pub show_unaired_next_up: bool,
    #[serde(rename = "show_premieres_in_cw", default = "default_true")]
    pub show_premieres_in_cw: bool,
    #[serde(rename = "blur_continue_watching_next_up", default)]
    pub blur_next_up: bool,
    #[serde(rename = "dismissedNextUpKeys", default)]
    pub dismissed_next_up_keys: BTreeSet<String>,
    #[serde(rename = "showResumePromptOnLaunch", default = "default_true")]
    pub show_resume_prompt_on_launch: bool,
    #[serde(rename = "sort_mode", default)]
    pub sort_mode: ContinueWatchingSortMode,
    #[serde(rename = "click_action", default)]
    pub click_action: ContinueWatchingClickAction,
}

impl Default for StoredContinueWatchingPreferences {
    /// Kotlin field defaults (ContinueWatchingPreferencesRepository.kt:13-31).
    fn default() -> Self {
        Self {
            is_visible: true,
            style: ContinueWatchingSectionStyle::default(),
            up_next_from_furthest_episode: true,
            use_episode_thumbnails: true,
            show_unaired_next_up: true,
            show_premieres_in_cw: true,
            blur_next_up: false,
            dismissed_next_up_keys: BTreeSet::new(),
            show_resume_prompt_on_launch: true,
            sort_mode: ContinueWatchingSortMode::default(),
            click_action: ContinueWatchingClickAction::default(),
        }
    }
}

/// Ports `ContinueWatchingItem` (WatchProgressModels.kt:240-270):
/// the continue-watching row projection (in-progress resume or
/// next-up seed). Display-only; `progress_fraction` is f64 where
/// Kotlin uses Float (matching `WatchProgressEntry::progress_fraction`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ContinueWatchingItem {
    #[serde(rename = "parentMetaId")]
    pub parent_meta_id: String,
    #[serde(rename = "parentMetaType")]
    pub parent_meta_type: String,
    #[serde(rename = "videoId")]
    pub video_id: String,
    pub title: String,
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "imageUrl")]
    pub image_url: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "pauseDescription")]
    pub pause_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    #[serde(default, rename = "isNextUp")]
    pub is_next_up: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "nextUpSeedSeasonNumber")]
    pub next_up_seed_season_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "nextUpSeedEpisodeNumber")]
    pub next_up_seed_episode_number: Option<i64>,
    #[serde(rename = "resumePositionMs")]
    pub resume_position_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "resumeProgressFraction")]
    pub resume_progress_fraction: Option<f64>,
    #[serde(rename = "durationMs")]
    pub duration_ms: i64,
    #[serde(rename = "progressFraction")]
    pub progress_fraction: f64,
    #[serde(default, rename = "isReleaseAlert")]
    pub is_release_alert: bool,
    #[serde(default, rename = "isNewSeasonRelease")]
    pub is_new_season_release: bool,
    #[serde(default, rename = "isPremiere")]
    pub is_premiere: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rawPosterUrl")]
    pub raw_poster_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rawBackgroundUrl")]
    pub raw_background_url: Option<String>,
    #[serde(default, rename = "shufflePlayback")]
    pub shuffle_playback: bool,
    #[serde(default, rename = "isWatched")]
    pub is_watched: bool,
}
