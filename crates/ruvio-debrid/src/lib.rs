//! Debrid resolution (TorBox / Premiumize / Real-Debrid) + cloud library.
//!
//! Ports: `features/debrid/DebridApiClients.kt`, `DebridApiModels.kt`,
//! `DirectDebridResolver.kt`, `DirectDebridStreamPreparer.kt`,
//! `LocalDebridService.kt`, `LocalDebridAvailabilityService.kt`,
//! `DebridMagnetBuilder.kt`, `DebridStreamFormatter*.kt`,
//! `features/cloud/*`.
//!
//! Provider wire APIs (unchanged):
//! - TorBox: `https://api.torbox.app/v5` (Bearer) — `checkcached`, `createtorrent`, `requestdl`, `mylist`
//! - Premiumize: `https://www.premiumize.me/api` (apikey) — `cache/check`, `transfer/create`, `item/list`
//! - Real-Debrid: `https://api.real-debrid.com/rest/1.0` (Bearer) — `torrents/instantAvailability`, `addMagnet`, `unrestrict/link`

pub mod clients;
pub mod device_auth;
pub mod file_selectors;
pub mod formatter;
pub mod presentation;
pub mod providers;
pub mod resolver;
pub mod settings;
pub mod template;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::BTreeMap;

use ruvio_models::*;

pub use clients::{
    CreatedTorrent, DebridError, EndpointSpec, ExistingTorrent, MutationGate,
    PremiumizeAccountInfo, PremiumizeApiClient, PremiumizeCloudItem, PremiumizeDirectFile,
    RealDebridAccountInfo, RealDebridApiClient, RealDebridFileInfo, RealDebridListItem,
    RealDebridTorrentInfo, RealDebridUnrestrict, SettingsMutationGate, StaticMutationGate,
    TorBoxAccountInfo, TorBoxCloudItem, TorBoxCloudKind, TorBoxFileInfo, TorBoxTorrentInfo,
    TorboxApiClient, DEBRID_ENDPOINTS,
};
pub use resolver::{
    build_magnet_uri, magnet_from_stream, preparation_key, CancelToken, DebridPlaybackResolver,
    DebridResolveOutcome, InstantPlaybackPreparer,
};
pub use providers::{PremiumizeClient, RealDebridClient, TorBoxClient};
pub use settings::DebridSettingsRepository;
pub use device_auth::{
    clear_pending_device_session, load_pending_device_session, poll_premiumize_device_auth,
    poll_torbox_device_auth, premiumize_client_id_from_env,
    premiumize_device_authorization_from_response, premiumize_device_authorization_token_result,
    save_pending_device_session, start_premiumize_device_auth, start_torbox_device_auth,
    torbox_device_authorization_token_result, DebridDeviceAuthorization,
    DebridDeviceAuthorizationTokenResult,
};
pub use file_selectors::{
    select_premiumize_file, select_real_debrid_file, select_torbox_file,
};
pub use formatter::{language_emoji, DebridStreamFormatter};
pub use presentation::{
    apply_preferences, apply_preferences_with_facts, apply_presentation,
    effective_preferences, is_managed_debrid_stream, renders_badges, stream_facts,
    DebridStreamFacts,
};

/// Magnet construction (DebridMagnetBuilder.kt).
pub fn build_magnet(info_hash: &str, name: Option<&str>, trackers: &[String]) -> String {
    let mut magnet = format!("magnet:?xt=urn:btih:{}", info_hash.trim());
    if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
        magnet.push_str(&format!("&dn={}", percent_encode(name)));
    }
    for tracker in trackers {
        if !tracker.trim().is_empty() {
            magnet.push_str(&format!("&tr={}", percent_encode(tracker.trim())));
        }
    }
    magnet
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for b in value.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Best playable file inside a torrent file list (largest video file whose
/// name contains `must_include` when set) — shared by all providers.
pub fn select_torrent_file<'a>(files: &'a [DebridFile], must_include: Option<&str>) -> Option<&'a DebridFile> {
    let is_video = |f: &DebridFile| {
        let name = f.name.to_ascii_lowercase();
        [".mkv", ".mp4", ".avi", ".mov", ".webm", ".m4v", ".ts", ".wmv"]
            .iter()
            .any(|ext| name.ends_with(ext))
    };
    let mut candidates: Vec<&DebridFile> = files.iter().filter(|f| is_video(f)).collect();
    if candidates.is_empty() {
        candidates = files.iter().collect();
    }
    if let Some(needle) = must_include.filter(|n| !n.trim().is_empty()) {
        let needle = needle.to_ascii_lowercase();
        let matched: Vec<&DebridFile> = candidates
            .iter()
            .filter(|f| f.name.to_ascii_lowercase().contains(&needle))
            .cloned()
            .collect();
        if !matched.is_empty() {
            candidates = matched;
        }
    }
    candidates.into_iter().max_by_key(|f| f.size)
}

#[derive(Debug, Clone, PartialEq)]
pub struct DebridFile {
    pub id: Option<String>,
    pub name: String,
    pub size: i64,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedDebridLink {
    pub provider_id: String,
    pub download_url: String,
    pub filename: Option<String>,
    pub files: Vec<DebridFile>,
}

#[async_trait]
pub trait DebridApi: Send + Sync {
    fn provider(&self) -> DebridProvider;
    fn api_key(&self) -> &str;

    /// Instant-cache probe for infohashes → cached subset (lowercased hashes).
    async fn check_cached(&self, info_hashes: &[String]) -> Result<Vec<String>>;

    /// Add magnet (or reuse cached torrent), unrestrict the best file.
    async fn resolve_magnet(&self, magnet: &str, must_include: Option<&str>) -> Result<ResolvedDebridLink>;

    /// Cloud library listing (capability `CloudLibrary` only).
    async fn cloud_list(&self, folder_id: Option<&str>) -> Result<Vec<CloudLibraryItem>> {
        let _ = folder_id;
        Err(anyhow!("cloud library unsupported for provider {}", self.provider().id))
    }
}

/// Factory mapping a configured credential to its client.
pub fn create_client(provider_id: &str, api_key: String) -> Option<Box<dyn DebridApi>> {
    match provider_id {
        TORBOX_ID => Some(Box::new(TorBoxClient::new(api_key))),
        PREMIUMIZE_ID => Some(Box::new(PremiumizeClient::new(api_key))),
        REAL_DEBRID_ID => Some(Box::new(RealDebridClient::new(api_key))),
        _ => DebridProviders::by_id(Some(provider_id)).map(|_| {
            // Unknown-but-registered providers fall back to Real-Debrid shape;
            // in practice the registry is closed (TorBox/Premiumize/RD).
            Box::new(RealDebridClient::new(api_key)) as Box<dyn DebridApi>
        }),
    }
}

/// Local resolution service (LocalDebridService.kt): tries the preferred
/// resolver first, then the others, caching by magnet.
pub struct LocalDebridService {
    settings: DebridSettings,
}

impl LocalDebridService {
    pub fn new(settings: DebridSettings) -> Self {
        Self { settings }
    }

    pub fn clients(&self) -> Vec<Box<dyn DebridApi>> {
        let mut out = Vec::new();
        if let Some(preferred) = self.settings.preferred_resolver_service() {
            if let Some(client) = create_client(&preferred.provider.id, preferred.api_key.clone()) {
                out.push(client);
            }
        }
        for credential in self.settings.configured_resolver_services() {
            if Some(&credential.provider.id) == self.settings.active_resolver_provider_id().as_ref() {
                continue;
            }
            if let Some(client) = create_client(&credential.provider.id, credential.api_key.clone()) {
                out.push(client);
            }
        }
        out
    }

    /// Batch cache-check across configured providers; annotates streams with
    /// `StreamDebridCacheStatus` (LocalDebridAvailabilityService.kt).
    pub async fn annotate_cache_status(&self, streams: &mut [StreamItem]) -> Result<()> {
        let hashes: Vec<String> = streams
            .iter()
            .filter_map(|s| s.p2p_info_hash())
            .collect();
        if hashes.is_empty() {
            return Ok(());
        }
        for client in self.clients() {
            let provider = client.provider();
            if !provider.supports(DebridProviderCapability::LocalTorrentCacheCheck) && !provider.supports(DebridProviderCapability::ClientResolve) {
                continue;
            }
            let cached = client.check_cached(&hashes).await.unwrap_or_default();
            if cached.is_empty() {
                continue;
            }
            let cached_set: std::collections::BTreeSet<String> =
                cached.iter().map(|h| h.to_ascii_lowercase()).collect();
            for stream in streams.iter_mut() {
                if let Some(hash) = stream.p2p_info_hash() {
                    if cached_set.contains(&hash.to_ascii_lowercase()) && stream.debrid_cache_status.is_none() {
                        stream.debrid_cache_status = Some(StreamDebridCacheStatus {
                            provider_id: provider.id.clone(),
                            provider_name: provider.display_name.clone(),
                            state: StreamDebridCacheState::Cached,
                            cached_name: stream.behavior_hints.filename.clone(),
                            cached_size: stream.behavior_hints.video_size,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Resolve one stream (clientResolve or torrent) into a playable URL.
    pub async fn resolve_stream(&self, stream: &StreamItem) -> Result<ResolvedDebridLink> {
        let info_hash = stream
            .p2p_info_hash()
            .ok_or_else(|| anyhow!("stream has no infoHash"))?;
        let magnet = stream
            .torrent_magnet_uri()
            .unwrap_or_else(|| build_magnet(&info_hash, stream.behavior_hints.filename.as_deref(), &stream.p2p_trackers()));
        let must_include = stream.behavior_hints.filename.as_deref();
        let mut last_err: Option<anyhow::Error> = None;
        for client in self.clients() {
            // Direct clientResolve streams name their service; prefer it.
            if let Some(service) = stream.client_resolve.as_ref().and_then(|c| c.service.as_deref()) {
                if !client.provider().id.eq_ignore_ascii_case(service) {
                    continue;
                }
            }
            match client.resolve_magnet(&magnet, must_include).await {
                Ok(resolved) => return Ok(resolved),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("no debrid resolver configured")))
    }
}

// Settings persistence lives in `settings` (`DebridSettingsRepository`,
// Phase 5 step 2): per-field kv codec with API keys only in the
// SecureStore. The earlier whole-snapshot JSON blob helpers were
// removed — they serialized provider API keys into kv.

/// Prepared playback: direct URL + headers to hand to the player
/// (DirectDebridStreamPreparer.kt output).
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedPlayback {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub filename: Option<String>,
}

pub fn prepare_playback(resolved: &ResolvedDebridLink) -> PreparedPlayback {
    PreparedPlayback {
        url: resolved.download_url.clone(),
        headers: BTreeMap::new(),
        filename: resolved.filename.clone(),
    }
}
