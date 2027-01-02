//! Tracking providers (Trakt / Simkl / MDBList) + unified scrobble surface.
//!
//! Ports:
//! - `features/trakt/*` (35 files) — OAuth, `/sync/watched|history|playback`,
//!   `/scrobble/{start,pause,stop}`, ratings, comments, library
//! - `features/simkl/*` (33 files) — PKCE OAuth, `/sync/history`, scrobble
//! - `features/mdblist/*` (52 files) — API-key auth, ratings, library, scrobble
//! - `features/tracking/*` — provider abstraction, attribution, merge rules
//!
//! The Rust port keeps the *domain* merge logic (which provider wins for
//! Continue Watching / watched state) in `ruvio-library`; this crate is the
//! wire layer plus DTO→model projections.

pub mod mdblist;
pub mod simkl;
pub mod trakt;
pub mod anilist;
pub mod myanimelist;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use std::collections::BTreeMap;
use std::sync::Arc;

use ruvio_models::*;
use ruvio_storage::KeyValueStore;

pub use mdblist::MdbListClient;
pub use simkl::{generate_pkce_material, SimklClient, SimklPkceMaterial};
pub use trakt::TraktClient;
pub use anilist::AnilistClient;
pub use myanimelist::MyAnimeListClient;

pub const TRAKT_PROVIDER_ID: &str = "trakt";
/// Anime list providers (phase: AniList/MyAnimeList tracking, logic
/// modelled on Mihon's `data/track/anilist|myanimelist` services:
/// bind-on-first-sight, auto-add entries, progress/status updates
/// with completion rules — adapted from chapters/volumes to
/// episodes/seasons).
pub const ANILIST_PROVIDER_ID: &str = "anilist";
pub const MYANIMELIST_PROVIDER_ID: &str = "myanimelist";
pub const SIMKL_PROVIDER_ID: &str = "simkl";
pub const MDBLIST_PROVIDER_ID: &str = "mdblist";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OAuthTokenSet {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default, rename = "expires_in")]
    pub expires_in: i64,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub created_at: i64,
}

/// One scrobble/history target in provider-neutral form.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackTarget {
    pub media_type: String,
    pub title: String,
    pub year: Option<i64>,
    pub external_ids: TrackingExternalIds,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub watched_at_epoch_ms: Option<i64>,
}

impl TrackTarget {
    pub fn from_progress(entry: &WatchProgressEntry) -> Self {
        Self {
            media_type: entry.parent_meta_type.clone(),
            title: entry.title.clone(),
            year: None,
            external_ids: TrackingExternalIds::default(),
            season: entry.season_number,
            episode: entry.episode_number,
            watched_at_epoch_ms: Some(entry.last_updated_epoch_ms),
        }
    }

    /// Watched-episode target (season/episode from the item; movies
    /// carry neither). Used by the anime list trackers, whose
    /// binding/progress keying is per-season like Mihon's
    /// per-volume chapter tracking.
    pub fn from_watched(item: &WatchedItem) -> Self {
        Self {
            media_type: item.media_type.clone(),
            title: item.name.clone(),
            year: None,
            external_ids: TrackingExternalIds::default(),
            season: item.season,
            episode: item.episode,
            watched_at_epoch_ms: Some(item.marked_at_epoch_ms),
        }
    }
}

/// Normalized remote dump used by the sync engines.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackingSnapshot {
    pub watched: Vec<WatchedItem>,
    pub library: Vec<LibraryItem>,
    pub playback: Vec<WatchProgressEntry>,
}

#[async_trait]
pub trait TrackingProviderApi: Send + Sync {
    fn provider_id(&self) -> &str;
    fn is_connected(&self) -> bool;

    async fn fetch_snapshot(&self) -> Result<TrackingSnapshot>;
    async fn scrobble(&self, action: TrackingScrobbleAction, target: &TrackTarget, progress_percent: f64) -> Result<()>;
    async fn add_history(&self, targets: &[TrackTarget]) -> Result<()>;
    async fn remove_history(&self, targets: &[TrackTarget]) -> Result<()>;
    async fn set_list_status(&self, target: &TrackTarget, status: TrackingListStatus) -> Result<()>;
}

/// Fan-out coordinator (TrackingScrobbleCoordinator.kt): scrobble to every
/// connected provider, never failing the player because one is down.
pub struct ScrobbleCoordinator {
    providers: Vec<Box<dyn TrackingProviderApi>>,
}

impl ScrobbleCoordinator {
    pub fn new() -> Self {
        Self { providers: Vec::new() }
    }

    pub fn register(&mut self, provider: Box<dyn TrackingProviderApi>) {
        self.providers.push(provider);
    }

    pub async fn scrobble_all(&self, action: TrackingScrobbleAction, target: &TrackTarget, progress_percent: f64) -> Vec<(String, Result<()>)> {
        let mut out = Vec::new();
        for provider in &self.providers {
            if !provider.is_connected() {
                continue;
            }
            let result = provider.scrobble(action, target, progress_percent).await;
            out.push((provider.provider_id().to_string(), result));
        }
        out
    }
}

impl Default for ScrobbleCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

// ---------- Anime list tracking (AniList / MyAnimeList) ----------

/// Provider-neutral list-entry status (Mihon `Track` statuses;
/// AniList MediaListStatus and MAL list_status both map onto it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimeListStatus {
    Watching,
    Completed,
    Paused,
    Dropped,
    Planning,
    Repeating,
}

impl AnimeListStatus {
    pub fn from_tracking(status: TrackingListStatus) -> Self {
        match status {
            TrackingListStatus::Watching => Self::Watching,
            TrackingListStatus::PlanToWatch => Self::Planning,
            TrackingListStatus::OnHold => Self::Paused,
            TrackingListStatus::Completed => Self::Completed,
            TrackingListStatus::Dropped => Self::Dropped,
        }
    }

    pub fn to_tracking(self) -> TrackingListStatus {
        match self {
            Self::Watching | Self::Repeating => TrackingListStatus::Watching,
            Self::Planning => TrackingListStatus::PlanToWatch,
            Self::Paused => TrackingListStatus::OnHold,
            Self::Completed => TrackingListStatus::Completed,
            Self::Dropped => TrackingListStatus::Dropped,
        }
    }
}

/// Remote list entry as normalized by both anime clients
/// (Mihon `Track` remote fields: library id, status, progress,
/// total units, score).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteListEntry {
    pub provider_media_id: i64,
    pub list_id: Option<i64>,
    pub status: AnimeListStatus,
    pub progress: i64,
    pub total: Option<i64>,
    pub score: i64,
    /// Display title from the provider (snapshot projections).
    pub title: String,
}

/// One search candidate in provider-neutral form (for the shared
/// auto-bind scorer; Mihon leaves picking to the user UI, the
/// anime auto-add flow needs a deterministic pick).
#[derive(Debug, Clone, PartialEq)]
pub struct AnimeMediaRef {
    pub provider_media_id: i64,
    pub titles: Vec<String>,
    pub format: Option<String>,
    pub year: Option<i64>,
    pub episodes: Option<i64>,
    pub popularity: i64,
}

/// Content key for anime bindings: episodic targets key per season
/// (separate list entries per season on both providers), movies
/// key bare. `season` defaults to 1 when an episode is present
/// but the season is unknown.
pub fn anime_content_key(parent_id: &str, season: Option<i64>, episodic: bool) -> String {
    if episodic {
        format!("{parent_id}:s{}", season.unwrap_or(1))
    } else {
        parent_id.to_string()
    }
}

/// Stored remote ids for one content key.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackerBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anilist_media_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anilist_list_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mal_id: Option<i64>,
}

/// KV-backed anime tracker bindings (single JSON map per profile).
/// Bindings are hints, not truth: the service re-checks the remote
/// entry on every sync (Mihon `findLibManga`/`findListItem` flow).
pub struct TrackerBindings {
    store: Arc<dyn KeyValueStore>,
    profile_id: i64,
}

impl TrackerBindings {
    pub fn new(store: Arc<dyn KeyValueStore>, profile_id: i64) -> Self {
        Self { store, profile_id }
    }

    fn storage_key(&self) -> String {
        format!("anime_tracker_bindings:{}:v1", self.profile_id)
    }

    async fn load_map(&self) -> Result<BTreeMap<String, TrackerBinding>> {
        match self.store.get(&self.storage_key()).await? {
            Some(raw) => Ok(serde_json::from_str(&raw).unwrap_or_default()),
            None => Ok(BTreeMap::new()),
        }
    }

    pub async fn get(&self, content_key: &str) -> Result<Option<TrackerBinding>> {
        Ok(self.load_map().await?.get(content_key).cloned())
    }

    pub async fn put(&self, content_key: &str, binding: &TrackerBinding) -> Result<()> {
        let mut map = self.load_map().await?;
        map.insert(content_key.to_string(), binding.clone());
        let raw = serde_json::to_string(&map)?;
        self.store.put(&self.storage_key(), &raw).await.map_err(anyhow::Error::from)
    }

    pub async fn remove(&self, content_key: &str) -> Result<()> {
        let mut map = self.load_map().await?;
        if map.remove(content_key).is_some() {
            let raw = serde_json::to_string(&map)?;
            self.store.put(&self.storage_key(), &raw).await.map_err(anyhow::Error::from)?;
        }
        Ok(())
    }
}

/// Lowercase alphanumeric title normalization for matching
/// (punctuation → spaces, whitespace collapsed).
pub fn normalize_anime_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut last_space = true; // also trims leading space
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

fn title_jaccard(a: &str, b: &str) -> f64 {
    let na = normalize_anime_title(a);
    let nb = normalize_anime_title(b);
    let ta: std::collections::BTreeSet<&str> = na.split_whitespace().collect();
    let tb: std::collections::BTreeSet<&str> = nb.split_whitespace().collect();
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count() as f64;
    inter / union
}

/// Deterministic candidate score for auto-binding (higher = better).
/// Exact normalized title match dominates (1000); token overlap,
/// format fit for series/movie targets, year proximity, and a
/// popularity tiebreak follow. See `pick_anime_candidate` for the
/// acceptance threshold.
pub fn score_anime_candidate(
    target_title: &str,
    target_year: Option<i64>,
    target_is_movie: bool,
    candidate: &AnimeMediaRef,
) -> i64 {
    let normalized_target = normalize_anime_title(target_title);
    let mut best_jaccard = 0.0_f64;
    let mut exact = false;
    for variant in &candidate.titles {
        if normalize_anime_title(variant) == normalized_target && !normalized_target.is_empty() {
            exact = true;
        }
        best_jaccard = best_jaccard.max(title_jaccard(target_title, variant));
    }
    let mut score: i64 = if exact { 1000 } else { (best_jaccard * 400.0) as i64 };

    let format = candidate.format.as_deref().unwrap_or("").to_ascii_uppercase();
    let format_score: i64 = match format.as_str() {
        "TV" => {
            if target_is_movie {
                -200
            } else {
                50
            }
        }
        "TV_SHORT" => {
            if target_is_movie {
                -200
            } else {
                30
            }
        }
        "MOVIE" => {
            if target_is_movie {
                40
            } else {
                -200
            }
        }
        "ONA" => 10,
        "MUSIC" | "SPECIAL" | "MANGA" | "NOVEL" | "ONE_SHOT" | "CUSTOM" => -100,
        _ => 0,
    };
    score += format_score;

    if let (Some(want), Some(got)) = (target_year, candidate.year) {
        let diff = (want - got).abs();
        score += match diff {
            0 => 40,
            1 => 20,
            2 => 0,
            _ => -20 * diff,
        };
    }
    score += (candidate.popularity / 1000).min(10);
    score
}

/// Pick the auto-bind winner: the highest-scoring candidate, but
/// only when it clears the confidence bar (exact title match, or
/// strong token overlap with a format-compatible entry) so an
/// unrelated anime is never auto-added by mistake.
pub fn pick_anime_candidate<'a>(
    candidates: &'a [AnimeMediaRef],
    target_title: &str,
    target_year: Option<i64>,
    target_is_movie: bool,
) -> Option<&'a AnimeMediaRef> {
    let normalized_target = normalize_anime_title(target_title);
    let mut best: Option<(&AnimeMediaRef, i64)> = None;
    for candidate in candidates {
        let exact = candidate
            .titles
            .iter()
            .any(|v| normalize_anime_title(v) == normalized_target && !normalized_target.is_empty());
        let jaccard = candidate
            .titles
            .iter()
            .map(|v| title_jaccard(target_title, v))
            .fold(0.0_f64, f64::max);
        let format = candidate.format.as_deref().unwrap_or("").to_ascii_uppercase();
        let movie_format = format == "MOVIE";
        let format_compatible = movie_format == target_is_movie || (!target_is_movie && !movie_format);
        let confident = exact || (jaccard >= 0.8 && format_compatible);
        if !confident {
            continue;
        }
        let score = score_anime_candidate(target_title, target_year, target_is_movie, candidate);
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((candidate, score));
        }
    }
    best.map(|(c, _)| c)
}

/// Mihon `update()` status/progress rules adapted to episodes:
/// never regress, never reopen a completed entry, completion at
/// `progress == total` (total > 0), REPEATING sticks until done.
/// Returns `None` when the remote entry already matches (no-op).
pub fn decide_anime_update(
    remote: Option<&RemoteListEntry>,
    target_progress: i64,
    total: Option<i64>,
) -> Option<(AnimeListStatus, i64)> {
    let total = total.filter(|t| *t > 0);
    if let Some(remote) = remote {
        if remote.status == AnimeListStatus::Completed {
            return None;
        }
    }
    let remote_progress = remote.map(|r| r.progress).unwrap_or(0);
    let progress = target_progress.max(remote_progress).max(0);
    let status = match total {
        Some(total) if progress >= total => AnimeListStatus::Completed,
        _ => match remote {
            Some(r) if r.status == AnimeListStatus::Repeating => AnimeListStatus::Repeating,
            _ => AnimeListStatus::Watching,
        },
    };
    if let Some(remote) = remote {
        if remote.status == status && remote.progress == progress {
            return None;
        }
    }
    Some((status, progress))
}

/// Progress implied by a scrobble target: the episode number when
/// the episode completed, the previous episode while mid-episode,
/// 1 for a completed movie, 0 for a merely-started movie.
pub fn target_anime_progress(target: &TrackTarget, episode_completed: bool) -> i64 {
    match target.episode {
        Some(episode) => {
            if episode_completed {
                episode
            } else {
                (episode - 1).max(0)
            }
        }
        None => {
            if episode_completed {
                1
            } else {
                0
            }
        }
    }
}

/// ISO-8601 helper for `watched_at` payloads (Trakt/Simkl want UTC ISO).
pub fn iso_from_epoch_ms(epoch_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_ms)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

pub fn epoch_ms_from_iso(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value).ok().map(|dt| dt.timestamp_millis())
}
