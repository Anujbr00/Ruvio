//! Media-server providers: Plex, Jellyfin, Emby, MediaBrowser, Silo.
//!
//! Ports: `features/servers/ServerProvider.kt`, `ServerCatalog.kt`,
//! `ServerMatcher.kt`, `ServerPlayback.kt`, `ServerRepository.kt`,
//! subpackages `plex/`, `jellyfin/`, `emby/`, `mediabrowser/`, `silo/`.
//!
//! Credentials (tokens/passwords) are supplied by the caller from secure
//! storage and never logged. Jellyfin/Emby/MediaBrowser share one protocol
//! implementation (MediaBrowser auth headers), as upstream does.

pub mod jellyfin;
pub mod matcher;
pub mod plex;
pub mod silo;

use anyhow::Result;
use async_trait::async_trait;

use ruvio_models::*;

pub use jellyfin::JellyfinClient;
pub use matcher::{match_external_ids, match_score, server_item_to_preview, MatchCandidate};
pub use plex::PlexClient;
pub use silo::SiloClient;

pub const PROVIDER_PLEX: &str = "plex";
pub const PROVIDER_JELLYFIN: &str = "jellyfin";
pub const PROVIDER_EMBY: &str = "emby";
pub const PROVIDER_MEDIABROWSER: &str = "mediabrowser";
pub const PROVIDER_SILO: &str = "silo";

/// Normalized server item (provider wall-clock ids already converted).
#[derive(Debug, Clone, PartialEq)]
pub struct ServerItem {
    pub provider_id: String,
    pub server_id: String,
    pub item_id: String,
    pub media_type: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub overview: Option<String>,
    pub year: Option<i64>,
    pub external_ids: TrackingExternalIds,
    pub playback_position_ticks: Option<i64>,
    pub runtime_ticks: Option<i64>,
    pub is_played: bool,
    pub series_id: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
}

impl ServerItem {
    pub fn position_ms(&self) -> Option<i64> {
        self.playback_position_ticks.map(|t| ticks_to_ms(t))
    }
    pub fn duration_ms(&self) -> Option<i64> {
        self.runtime_ticks.map(ticks_to_ms)
    }
}

/// Jellyfin ticks are 100ns intervals.
pub fn ticks_to_ms(ticks: i64) -> i64 {
    ticks / 10_000
}

pub fn ms_to_ticks(ms: i64) -> i64 {
    ms * 10_000
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerSession {
    pub access_token: String,
    pub user_id: String,
    pub username: Option<String>,
}

#[async_trait]
pub trait ServerProvider: Send + Sync {
    fn provider_id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn base_url(&self) -> &str;

    /// Username/password sign-in (Jellyfin/Emby/Silo). Plex overrides with
    /// its PIN flow (`plex::sign_in_with_pin`).
    async fn authenticate(&self, username: &str, password: &str) -> Result<ServerSession>;

    async fn libraries(&self, session: &ServerSession) -> Result<Vec<ServerLibrary>>;

    async fn library_items(
        &self,
        session: &ServerSession,
        library_id: &str,
        start_index: usize,
        limit: usize,
    ) -> Result<Vec<ServerItem>>;

    async fn item(&self, session: &ServerSession, item_id: &str) -> Result<ServerItem>;

    /// Direct-stream URL for playback (no server transcoding).
    fn playback_url(&self, session: &ServerSession, item_id: &str) -> String;

    /// Report playback start/progress/stop so the server keeps resume state.
    async fn report_playback(
        &self,
        session: &ServerSession,
        item_id: &str,
        event: ServerPlaybackEventType,
        position_ms: i64,
        duration_ms: Option<i64>,
        play_method: ServerPlayMethod,
    ) -> Result<()>;

    /// Mark played/unplayed on the server.
    async fn set_played(&self, session: &ServerSession, item_id: &str, played: bool) -> Result<()>;
}

/// Build a provider client for `provider_id` (unknown → Jellyfin shape,
/// matching upstream's shared MediaBrowser implementation).
pub fn create_provider(provider_id: &str, base_url: String, client_name: String) -> Box<dyn ServerProvider> {
    match provider_id {
        PROVIDER_PLEX => Box::new(PlexClient::new(base_url, client_name)),
        PROVIDER_SILO => Box::new(SiloClient::new(base_url)),
        PROVIDER_EMBY => Box::new(JellyfinClient::new(PROVIDER_EMBY.to_string(), base_url, client_name)),
        PROVIDER_MEDIABROWSER => Box::new(JellyfinClient::new(PROVIDER_MEDIABROWSER.to_string(), base_url, client_name)),
        _ => Box::new(JellyfinClient::new(PROVIDER_JELLYFIN.to_string(), base_url, client_name)),
    }
}
