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

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use ruvio_models::*;

pub use mdblist::MdbListClient;
pub use simkl::{generate_pkce_material, SimklClient, SimklPkceMaterial};
pub use trakt::TraktClient;

pub const TRAKT_PROVIDER_ID: &str = "trakt";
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

/// ISO-8601 helper for `watched_at` payloads (Trakt/Simkl want UTC ISO).
pub fn iso_from_epoch_ms(epoch_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_ms)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

pub fn epoch_ms_from_iso(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value).ok().map(|dt| dt.timestamp_millis())
}
