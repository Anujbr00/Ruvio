//! Direct debrid playback resolver, availability checks, and the
//! instant-playback preparer (Phase 5 step 4, design §3.6).
//!
//! Kotlin grounding: `DirectDebridResolver.kt` (cache TTL 15 min,
//! in-flight dedupe, `forceRefresh`, result taxonomy),
//! `DebridProviderApis.kt` (per-provider resolve chains),
//! `DebridMagnetBuilder.kt`, `DirectDebridStreamPreparer.kt`
//! (prioritization + 6/min, 30/hr background budget), and
//! `LocalDebridService.kt` (availability tri-state).
//!
//! Mutating-flow rules enforced here (design §3.3 + step-4
//! acceptance):
//! - The mutation gate is consulted inside the clients before
//!   every mutating request; flipping it off mid-flow stops all
//!   further mutations (later stages refuse, including cleanup).
//! - Ownership: the resolver establishes whether a RealDebrid
//!   torrent pre-existed (duplicate check by infohash *before*
//!   adding). Only torrents this flow created are ever deleted,
//!   only via the typed `CreatedTorrent` cleanup path, exactly
//!   once, on failure/cancellation — never on success, and never
//!   a pre-existing account torrent.
//! - No blind add retries: after an add timeout the flow checks
//!   the account for the infohash first; found → resume from
//!   that torrent, absent → fail without re-adding.
//! - Keys/gates are captured per resolver instance (built from
//!   one profile's settings repository), so one profile's key is
//!   never used for another profile's flow, and cache keys embed
//!   the key fingerprint.
//!
//! File selection inside chains uses the exact Kotlin
//! per-provider selectors (`file_selectors`, Phase 5 step 5).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruvio_models::{
    DebridProviders, StreamClientResolve, StreamDebridCacheState, StreamItem,
};

use crate::clients::{
    CreatedTorrent, DebridError, ExistingTorrent, MutationGate, PremiumizeApiClient,
    PremiumizeDirectFile, RealDebridApiClient, TorBoxCloudKind, TorboxApiClient,
};
use crate::file_selectors::{
    premiumize_display_name, select_premiumize_file, select_real_debrid_file,
    select_torbox_file,
};
use crate::percent_encode;

/// Successful-resolve cache TTL (Kotlin `DEBRID_RESOLVE_CACHE_TTL_MS`).
pub const RESOLVE_CACHE_TTL_MS: u64 = 15 * 60 * 1000;
/// Background instant-preparation budget (Kotlin preparer).
const MAX_PREPARES_PER_MINUTE: usize = 6;
const MAX_PREPARES_PER_HOUR: usize = 30;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * 60 * 1000;

/// Cooperative cancellation token checked between flow stages.
/// Cancelling stops the flow at the next stage boundary and runs
/// the same cleanup path as a failure (RealDebrid: delete the
/// flow-created torrent once, gate permitting).
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Resolve result taxonomy (Kotlin `DirectDebridResolveResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebridResolveOutcome {
    Success {
        url: String,
        filename: Option<String>,
        video_size: Option<i64>,
    },
    MissingApiKey,
    NotCached,
    Stale,
    Error,
}

impl DebridResolveOutcome {
    pub fn is_success(&self) -> bool {
        matches!(self, DebridResolveOutcome::Success { .. })
    }

    fn success(url: String, filename: Option<String>, video_size: Option<i64>) -> Self {
        Self::Success {
            url,
            filename: filename.filter(|s| !s.trim().is_empty()),
            video_size,
        }
    }
}

fn non_blank(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Kotlin `buildMagnetUri(resolve)`: `magnet:?xt=urn:btih:<hash>`
/// plus distinct normalized trackers (`&tr=<encoded>`).
pub fn build_magnet_uri(info_hash: Option<&str>, sources: &[String]) -> Option<String> {
    let hash = non_blank(info_hash)?;
    let mut out = format!("magnet:?xt=urn:btih:{hash}");
    for tracker in normalized_trackers(sources) {
        out.push_str("&tr=");
        out.push_str(&percent_encode(&tracker));
    }
    Some(out)
}

/// Kotlin `DebridMagnetBuilder.fromStream`: existing magnet URI
/// wins; otherwise infohash + optional `dn` + trackers.
pub fn magnet_from_stream(stream: &StreamItem) -> Option<String> {
    if let Some(existing) = non_blank(stream.torrent_magnet_uri().as_deref()) {
        return Some(existing);
    }
    let hash = non_blank(stream.p2p_info_hash().as_deref())?;
    let mut out = format!("magnet:?xt=urn:btih:{hash}");
    if let Some(filename) = non_blank(stream.behavior_hints.filename.as_deref()) {
        out.push_str("&dn=");
        out.push_str(&percent_encode(&filename));
    }
    for tracker in normalized_trackers(&stream.sources) {
        out.push_str("&tr=");
        out.push_str(&percent_encode(&tracker));
    }
    Some(out)
}

fn normalized_trackers(sources: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for source in sources {
        let value = source.trim();
        if value.is_empty() || value.to_lowercase().starts_with("dht:") {
            continue;
        }
        let value = value.strip_prefix("tracker:").unwrap_or(value).trim();
        if !value.is_empty() && !out.iter().any(|t| t == value) {
            out.push(value.to_string());
        }
    }
    out
}

/// Extract the btih hash from a magnet URI (for duplicate checks).
fn magnet_info_hash(magnet: &str) -> Option<String> {
    let start = magnet.find("xt=urn:btih:")? + "xt=urn:btih:".len();
    let rest = &magnet[start..];
    let hash = rest.split('&').next().unwrap_or(rest).trim();
    if hash.is_empty() {
        None
    } else {
        Some(hash.to_string())
    }
}

// ---------------------------------------------------------------------
// Resolver
// ---------------------------------------------------------------------

/// Everything a provider chain needs, derived from the stream
/// exactly like the Kotlin `StreamClientResolve` inputs.
#[derive(Debug, Clone)]
struct ResolvePlan {
    magnet: Option<String>,
    /// Premiumize source fallback chain (magnet, then direct URL).
    premiumize_source: Option<String>,
    fallback_filename: Option<String>,
    fallback_size: Option<i64>,
    /// Resolve metadata handed to the file selectors. For local
    /// torrent resolves this is Kotlin's synthesized
    /// `toResolveMetadata` shape (filename/fileIdx from the stream).
    client_resolve: StreamClientResolve,
    season: Option<i64>,
    episode: Option<i64>,
}

enum PlannedResolve {
    Ready {
        provider: &'static str,
        plan: ResolvePlan,
        cache_key: Option<String>,
    },
    Done(DebridResolveOutcome),
}

struct InFlightCell {
    state: Mutex<Option<DebridResolveOutcome>>,
    ready: tokio::sync::Notify,
}

impl InFlightCell {
    fn set(&self, outcome: DebridResolveOutcome) {
        *self.state.lock().unwrap() = Some(outcome);
        self.ready.notify_waiters();
    }

    async fn wait(&self) -> DebridResolveOutcome {
        loop {
            let notified = self.ready.notified();
            tokio::pin!(notified);
            // Register interest before checking, so a set() racing
            // the check still wakes us.
            let _ = notified.as_mut().enable();
            if let Some(outcome) = self.state.lock().unwrap().clone() {
                return outcome;
            }
            notified.await;
        }
    }
}

/// The direct-playback debrid resolver. One instance serves one
/// profile's clients (keys + gate captured at construction);
/// build a new one on profile switch.
pub struct DebridPlaybackResolver<H> {
    torbox: Option<Arc<TorboxApiClient<H>>>,
    premiumize: Option<Arc<PremiumizeApiClient<H>>>,
    realdebrid: Option<Arc<RealDebridApiClient<H>>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    cache: Mutex<HashMap<String, (u64, DebridResolveOutcome)>>,
    in_flight: Mutex<HashMap<String, Arc<InFlightCell>>>,
}

impl<H> DebridPlaybackResolver<H> {
    pub fn new(
        torbox: Option<TorboxApiClient<H>>,
        premiumize: Option<PremiumizeApiClient<H>>,
        realdebrid: Option<RealDebridApiClient<H>>,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        Self {
            torbox: torbox.map(Arc::new),
            premiumize: premiumize.map(Arc::new),
            realdebrid: realdebrid.map(Arc::new),
            clock,
            cache: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    /// Resolver with the system clock (epoch ms).
    pub fn with_system_clock(
        torbox: Option<TorboxApiClient<H>>,
        premiumize: Option<PremiumizeApiClient<H>>,
        realdebrid: Option<RealDebridApiClient<H>>,
    ) -> Self {
        Self::new(torbox, premiumize, realdebrid, system_clock())
    }

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }
}

pub fn system_clock() -> Arc<dyn Fn() -> u64 + Send + Sync> {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    })
}

impl<H: ruvio_net::HttpClient + Send + Sync + 'static> DebridPlaybackResolver<H> {
    /// Resolve a stream to a playable URL (Kotlin
    /// `DirectDebridPlaybackResolver.resolve`). `force_refresh`
    /// evicts any cached success first. Cancellation is
    /// cooperative, checked between stages.
    pub async fn resolve(
        &self,
        stream: &StreamItem,
        season: Option<i64>,
        episode: Option<i64>,
        force_refresh: bool,
        cancel: &CancelToken,
    ) -> DebridResolveOutcome {
        if cancel.is_cancelled() {
            return DebridResolveOutcome::Error;
        }
        let (provider, plan, cache_key) = match self.build_plan(stream, season, episode) {
            PlannedResolve::Done(outcome) => return outcome,
            PlannedResolve::Ready {
                provider,
                plan,
                cache_key,
            } => (provider, plan, cache_key),
        };

        let Some(cache_key) = cache_key else {
            return self.resolve_uncached(provider, &plan, cancel).await;
        };

        if force_refresh {
            self.cache.lock().unwrap().remove(&cache_key);
        }
        if let Some(cached) = self.cached_outcome(&cache_key) {
            return cached;
        }

        let (cell, owns) = {
            let mut in_flight = self.in_flight.lock().unwrap();
            match in_flight.get(&cache_key) {
                Some(existing) => (existing.clone(), false),
                None => {
                    let cell = Arc::new(InFlightCell {
                        state: Mutex::new(None),
                        ready: tokio::sync::Notify::new(),
                    });
                    in_flight.insert(cache_key.clone(), cell.clone());
                    (cell, true)
                }
            }
        };
        if !owns {
            let outcome = cell.wait().await;
            if cancel.is_cancelled() {
                return DebridResolveOutcome::Error;
            }
            return outcome;
        }

        let outcome = self.resolve_uncached(provider, &plan, cancel).await;
        if outcome.is_success() {
            self.cache
                .lock()
                .unwrap()
                .insert(cache_key.clone(), (self.now_ms(), outcome.clone()));
        }
        cell.set(outcome.clone());
        {
            let mut in_flight = self.in_flight.lock().unwrap();
            if in_flight
                .get(&cache_key)
                .map(|c| Arc::ptr_eq(c, &cell))
                .unwrap_or(false)
            {
                in_flight.remove(&cache_key);
            }
        }
        outcome
    }

    /// Cached success for a stream, as a prepared (playable)
    /// stream copy — preparer fast path (Kotlin
    /// `cachedPlayableStream`).
    pub fn cached_playable_stream(
        &self,
        stream: &StreamItem,
        season: Option<i64>,
        episode: Option<i64>,
    ) -> Option<StreamItem> {
        let (_, _, cache_key) = match self.build_plan(stream, season, episode) {
            PlannedResolve::Done(_) => return None,
            PlannedResolve::Ready {
                provider,
                plan,
                cache_key,
            } => (provider, plan, cache_key),
        };
        let key = cache_key?;
        let outcome = self.cached_outcome(&key)?;
        match outcome {
            DebridResolveOutcome::Success { .. } => Some(apply_outcome(stream, &outcome)),
            _ => None,
        }
    }

    fn cached_outcome(&self, cache_key: &str) -> Option<DebridResolveOutcome> {
        let mut cache = self.cache.lock().unwrap();
        let (cached_at, outcome) = cache.get(cache_key)?.clone();
        let age = self.now_ms() as i128 - cached_at as i128;
        if (0..=RESOLVE_CACHE_TTL_MS as i128).contains(&age) {
            Some(outcome)
        } else {
            cache.remove(cache_key);
            None
        }
    }

    fn build_plan(
        &self,
        stream: &StreamItem,
        season: Option<i64>,
        episode: Option<i64>,
    ) -> PlannedResolve {
        if let Some(resolve) = &stream.client_resolve {
            let Some(provider) = DebridProviders::by_id(resolve.service.as_deref())
            else {
                return PlannedResolve::Done(DebridResolveOutcome::Error);
            };
            let provider_id = provider.id;
            let (has_client, has_key, fingerprint, cache_key) = match provider_id.as_str() {
                "torbox" => match &self.torbox {
                    Some(c) => (
                        true,
                        c.has_api_key(),
                        c.key_fingerprint(),
                        client_resolve_cache_key(
                            &provider_id,
                            &c.key_fingerprint(),
                            resolve,
                            stream,
                            season,
                            episode,
                        ),
                    ),
                    None => (false, false, String::new(), None),
                },
                "premiumize" => match &self.premiumize {
                    Some(c) => (
                        true,
                        c.has_api_key(),
                        c.key_fingerprint(),
                        client_resolve_cache_key(
                            &provider_id,
                            &c.key_fingerprint(),
                            resolve,
                            stream,
                            season,
                            episode,
                        ),
                    ),
                    None => (false, false, String::new(), None),
                },
                "realdebrid" => match &self.realdebrid {
                    Some(c) => (
                        true,
                        c.has_api_key(),
                        c.key_fingerprint(),
                        client_resolve_cache_key(
                            &provider_id,
                            &c.key_fingerprint(),
                            resolve,
                            stream,
                            season,
                            episode,
                        ),
                    ),
                    None => (false, false, String::new(), None),
                },
                _ => (false, false, String::new(), None),
            };
            let _ = fingerprint;
            if !has_client {
                // Not the configured/active resolver for this profile.
                return PlannedResolve::Done(DebridResolveOutcome::Stale);
            }
            if !has_key {
                return PlannedResolve::Done(DebridResolveOutcome::MissingApiKey);
            }
            let magnet = non_blank(resolve.magnet_uri.as_deref())
                .or_else(|| build_magnet_uri(resolve.info_hash.as_deref(), &resolve.sources));
            let premiumize_source = magnet.clone().or_else(|| stream.playable_direct_url());
            return PlannedResolve::Ready {
                provider: leak_provider_id(&provider_id),
                plan: ResolvePlan {
                    magnet,
                    premiumize_source,
                    fallback_filename: non_blank(stream.behavior_hints.filename.as_deref()),
                    fallback_size: stream.behavior_hints.video_size,
                    client_resolve: resolve.clone(),
                    season,
                    episode,
                },
                cache_key,
            };
        }

        if stream.needs_local_debrid_resolve() {
            // Local torrent resolve: Torbox preferred, then
            // Premiumize (registry order in Kotlin's resolver
            // credential pick); RealDebrid has no local resolve.
            let (provider, fingerprint) = if let Some(c) = &self.torbox {
                ("torbox", c.key_fingerprint())
            } else if let Some(c) = &self.premiumize {
                ("premiumize", c.key_fingerprint())
            } else {
                return PlannedResolve::Done(DebridResolveOutcome::MissingApiKey);
            };
            let cache_key = local_resolve_cache_key(provider, &fingerprint, stream, season, episode);
            let magnet = magnet_from_stream(stream);
            // Kotlin `toResolveMetadata` for local torrent resolves.
            let synthesized = StreamClientResolve {
                resolve_type: Some("torrent".into()),
                info_hash: stream.info_hash.clone(),
                file_idx: stream.p2p_file_idx(),
                magnet_uri: stream.torrent_magnet_uri(),
                sources: stream.sources.clone(),
                filename: stream.behavior_hints.filename.clone(),
                season,
                episode,
                service: Some(provider.to_string()),
                is_cached: Some(
                    stream
                        .debrid_cache_status
                        .as_ref()
                        .map(|s| s.state == StreamDebridCacheState::Cached)
                        .unwrap_or(false),
                ),
                ..Default::default()
            };
            return PlannedResolve::Ready {
                provider,
                plan: ResolvePlan {
                    premiumize_source: magnet.clone(),
                    magnet,
                    fallback_filename: non_blank(stream.behavior_hints.filename.as_deref()),
                    fallback_size: stream.behavior_hints.video_size,
                    client_resolve: synthesized,
                    season,
                    episode,
                },
                cache_key,
            };
        }

        PlannedResolve::Done(DebridResolveOutcome::Stale)
    }

    async fn resolve_uncached(
        &self,
        provider: &str,
        plan: &ResolvePlan,
        cancel: &CancelToken,
    ) -> DebridResolveOutcome {
        match provider {
            "torbox" => match &self.torbox {
                Some(client) => resolve_torbox(client, plan, cancel).await,
                None => DebridResolveOutcome::Stale,
            },
            "premiumize" => match &self.premiumize {
                Some(client) => resolve_premiumize(client, plan, cancel).await,
                None => DebridResolveOutcome::Stale,
            },
            "realdebrid" => match &self.realdebrid {
                Some(client) => resolve_realdebrid(client, plan, cancel).await,
                None => DebridResolveOutcome::Stale,
            },
            _ => DebridResolveOutcome::Error,
        }
    }

    // -- Availability (Kotlin LocalDebridService semantics) ----------

    /// Cached subset of infos for Torbox (normalized hashes).
    /// `None` when no Torbox client is configured or the check
    /// fails (Kotlin returns null map).
    pub async fn torbox_cached_subset(&self, hashes: &[String]) -> Option<HashSet<String>> {
        let client = self.torbox.as_ref()?;
        match client.check_cached(hashes).await {
            Ok(cached) => Some(cached.into_iter().collect()),
            Err(_) => None,
        }
    }

    /// Tri-state cached check (Kotlin `isCached`): `None` =
    /// unknown (no client / error / blank hash).
    pub async fn is_torbox_cached(&self, hash: &str) -> Option<bool> {
        let normalized = hash.trim().to_lowercase();
        if normalized.is_empty() {
            return None;
        }
        let subset = self.torbox_cached_subset(&[normalized.clone()]).await?;
        Some(subset.contains(&normalized))
    }

    /// Per-item cached flags for Premiumize sources. `None` when
    /// no Premiumize client is configured or the check fails.
    pub async fn premiumize_cached_flags(&self, items: &[String]) -> Option<Vec<bool>> {
        let client = self.premiumize.as_ref()?;
        client.check_cache(items).await.ok()
    }
}

/// Provider ids are from the closed registry; intern the three
/// known values instead of leaking the computed String.
fn leak_provider_id(provider_id: &str) -> &'static str {
    match provider_id {
        "torbox" => "torbox",
        "premiumize" => "premiumize",
        "realdebrid" => "realdebrid",
        _ => "unknown",
    }
}

fn client_resolve_cache_key(
    provider_id: &str,
    fingerprint: &str,
    resolve: &StreamClientResolve,
    stream: &StreamItem,
    season: Option<i64>,
    episode: Option<i64>,
) -> Option<String> {
    let identity = resolve
        .info_hash
        .as_deref()
        .or(resolve.magnet_uri.as_deref())
        .or(resolve.torrent_name.as_deref())
        .or(resolve.filename.as_deref())?;
    let filename = resolve
        .filename
        .as_deref()
        .or(stream.behavior_hints.filename.as_deref())
        .unwrap_or("");
    Some(
        [
            provider_id.to_string(),
            fingerprint.to_string(),
            identity.trim().to_lowercase(),
            resolve.file_idx.map(|v| v.to_string()).unwrap_or_default(),
            filename.trim().to_lowercase(),
            (season.or(resolve.season)).map(|v| v.to_string()).unwrap_or_default(),
            (episode.or(resolve.episode)).map(|v| v.to_string()).unwrap_or_default(),
        ]
        .join("|"),
    )
}

fn local_resolve_cache_key(
    provider_id: &str,
    fingerprint: &str,
    stream: &StreamItem,
    season: Option<i64>,
    episode: Option<i64>,
) -> Option<String> {
    let magnet_uri = stream.torrent_magnet_uri();
    let identity = stream
        .info_hash
        .as_deref()
        .or(magnet_uri.as_deref())
        .or(stream.behavior_hints.filename.as_deref())?;
    Some(
        [
            provider_id.to_string(),
            fingerprint.to_string(),
            identity.trim().to_lowercase(),
            stream.file_idx.map(|v| v.to_string()).unwrap_or_default(),
            stream
                .behavior_hints
                .filename
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_lowercase(),
            season.map(|v| v.to_string()).unwrap_or_default(),
            episode.map(|v| v.to_string()).unwrap_or_default(),
        ]
        .join("|"),
    )
}

/// Prepared stream copy (Kotlin `withResolvedDebridUrl`).
pub fn apply_outcome(stream: &StreamItem, outcome: &DebridResolveOutcome) -> StreamItem {
    let mut prepared = stream.clone();
    if let DebridResolveOutcome::Success {
        url,
        filename,
        video_size,
    } = outcome
    {
        prepared.url = Some(url.clone());
        prepared.external_url = None;
        prepared.debrid_resolved = true;
        if filename.is_some() {
            prepared.behavior_hints.filename = filename.clone();
        }
        if video_size.is_some() {
            prepared.behavior_hints.video_size = *video_size;
        }
    }
    prepared
}

// ---------------------------------------------------------------------
// Provider chains
// ---------------------------------------------------------------------

async fn resolve_torbox<H: ruvio_net::HttpClient>(
    client: &TorboxApiClient<H>,
    plan: &ResolvePlan,
    cancel: &CancelToken,
) -> DebridResolveOutcome {
    use DebridResolveOutcome as Outcome;
    let Some(magnet) = plan.magnet.as_deref() else {
        return Outcome::Stale;
    };
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let created = match client.create_torrent(magnet).await {
        Ok(created) => created,
        Err(DebridError::Timeout) => {
            // Never blind-retry an add: check the account first.
            let hash = magnet_info_hash(magnet).unwrap_or_default();
            match client.find_torrent_by_hash(&hash).await {
                // Found by re-list: ownership unproven (no delete
                // path exists for Torbox; marked not flow-created
                // to keep the invariant uniform).
                Ok(Some(id)) => CreatedTorrent::new("torbox", id, false),
                _ => return Outcome::Error,
            }
        }
        Err(DebridError::Unauthorized) => return Outcome::Error,
        Err(DebridError::HttpStatus(409)) => return Outcome::NotCached,
        Err(DebridError::MutationsDisabled) => return Outcome::Stale,
        Err(DebridError::Transport(_)) => return Outcome::Error,
        Err(_) => return Outcome::Stale,
    };
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let Ok(torrent_id) = created.torrent_id().parse::<i64>() else {
        return Outcome::Stale;
    };
    let info = match client.torrent_info(torrent_id).await {
        Ok(info) => info,
        Err(_) => return Outcome::Stale,
    };
    let Some(file) = select_torbox_file(
        &info.files,
        &plan.client_resolve,
        plan.season,
        plan.episode,
    ) else {
        return Outcome::Stale;
    };
    let file_id = file.id.clone();
    if file_id.trim().is_empty() {
        return Outcome::Stale;
    }
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    match client
        .mint_download_link(TorBoxCloudKind::Torrents, &torrent_id.to_string(), Some(&file_id))
        .await
    {
        Ok(url) if !url.trim().is_empty() => {
            let display = file.display_name();
            let filename = if display.trim().is_empty() {
                plan.fallback_filename.clone()
            } else {
                Some(display)
            };
            Outcome::success(url, filename, Some(file.size))
        }
        _ => Outcome::Stale,
    }
}

async fn resolve_premiumize<H: ruvio_net::HttpClient>(
    client: &PremiumizeApiClient<H>,
    plan: &ResolvePlan,
    cancel: &CancelToken,
) -> DebridResolveOutcome {
    use DebridResolveOutcome as Outcome;
    let Some(source) = plan
        .premiumize_source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Outcome::Stale;
    };
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let files: Vec<PremiumizeDirectFile> = match client.direct_download(source).await {
        Ok(files) => files,
        Err(DebridError::Provider(message)) => {
            let lowered = message.to_lowercase();
            return if lowered.contains("cache") || lowered.contains("not found") {
                Outcome::NotCached
            } else {
                Outcome::Stale
            };
        }
        Err(DebridError::Unauthorized) => return Outcome::Error,
        Err(DebridError::MutationsDisabled) => return Outcome::Stale,
        Err(DebridError::Timeout) => {
            // No blind retry: probe the cloud listing for the
            // source first; resume only on an exact link match.
            return match client.list_all_items().await {
                Ok(items) => match items.iter().find(|item| {
                    item.link.as_deref().map(|l| l.trim()) == Some(source)
                }) {
                    Some(item) => {
                        let url = item.link.clone().unwrap_or_default();
                        if url.trim().is_empty() {
                            Outcome::Error
                        } else {
                            Outcome::success(
                                url,
                                item.name.clone().or_else(|| plan.fallback_filename.clone()),
                                item.size.or(plan.fallback_size),
                            )
                        }
                    }
                    None => Outcome::Error,
                },
                Err(_) => Outcome::Error,
            };
        }
        Err(DebridError::Transport(_)) => return Outcome::Error,
        Err(_) => return Outcome::Stale,
    };
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let Some(file) = select_premiumize_file(
        &files,
        &plan.client_resolve,
        plan.season,
        plan.episode,
    ) else {
        return Outcome::Stale;
    };
    let Some(url) = file.link.clone().filter(|s| !s.trim().is_empty()) else {
        return Outcome::Stale;
    };
    let display = premiumize_display_name(&file.path.clone().unwrap_or_default());
    Outcome::success(
        url,
        if display.trim().is_empty() {
            plan.fallback_filename.clone()
        } else {
            Some(display)
        }
        .or_else(|| plan.fallback_filename.clone()),
        file.size.or(plan.fallback_size),
    )
}

/// Dropped-future cleanup watchdog for a flow-created torrent.
///
/// Armed the moment the add response lands. Normal completion
/// disarms it (success: no delete; failure: the inline cleanup
/// deletes exactly once and this guard is disarmed first). If
/// the resolve future is dropped (task abort / caller timeout)
/// while armed, dropping the guard closes the channel and the
/// watchdog task — which owns a clone of the *same profile's*
/// client, never another profile's — runs the gate-checked
/// delete. Known limit: if the process dies before the watchdog
/// runs, the torrent remains provider-side (orphan garbage);
/// cooperative cancellation and normal failure paths do not
/// have this limit.
struct CleanupGuard<H> {
    disarm: Option<tokio::sync::oneshot::Sender<()>>,
    _marker: std::marker::PhantomData<H>,
}

impl<H: ruvio_net::HttpClient + Send + Sync + 'static> CleanupGuard<H> {
    fn arm(client: Arc<RealDebridApiClient<H>>, created: CreatedTorrent) -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            if rx.await.is_err() {
                // Guard dropped without disarming: the flow
                // future went away — clean up our torrent.
                let _ = client.delete_torrent(&created).await;
            }
        });
        Self {
            disarm: Some(tx),
            _marker: std::marker::PhantomData,
        }
    }

    fn disarm(&mut self) {
        if let Some(tx) = self.disarm.take() {
            let _ = tx.send(());
        }
    }
}

impl<H> Drop for CleanupGuard<H> {
    fn drop(&mut self) {
        // Closing the channel (without disarm) triggers the
        // watchdog cleanup; after disarm() this is a no-op.
        self.disarm.take();
    }
}

/// Ownership of the RealDebrid torrent under resolution.
enum TorrentRef {
    /// Created by this flow's add call — cleanup may delete it.
    Owned(CreatedTorrent),
    /// Pre-existing account torrent — never deleted.
    Existing(ExistingTorrent),
}

impl TorrentRef {
    fn torrent_id(&self) -> &str {
        match self {
            Self::Owned(c) => c.torrent_id(),
            Self::Existing(e) => e.torrent_id(),
        }
    }
}

async fn resolve_realdebrid<H: ruvio_net::HttpClient + Send + Sync + 'static>(
    client: &Arc<RealDebridApiClient<H>>,
    plan: &ResolvePlan,
    cancel: &CancelToken,
) -> DebridResolveOutcome {
    use DebridResolveOutcome as Outcome;
    let Some(magnet) = plan.magnet.as_deref() else {
        return Outcome::Stale;
    };
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let hash = magnet_info_hash(magnet);
    // Establish ownership BEFORE adding: duplicate check first.
    // A failed check leaves ownership unknown — the add still
    // proceeds, but the torrent is marked not-flow-created so
    // cleanup can never delete it.
    let precheck = match hash.as_deref() {
        Some(h) => client.find_torrent_by_hash(h).await,
        None => Ok(None),
    };
    let precheck_failed = precheck.is_err();
    let existing_id = match &precheck {
        Ok(Some(item)) if !item.id.trim().is_empty() => Some(item.id.clone()),
        _ => None,
    };
    let torrent_ref: TorrentRef = if let Some(id) = existing_id {
        TorrentRef::Existing(ExistingTorrent::new("realdebrid", id))
    } else {
        // Ownership is ours only when the pre-add check ran
        // cleanly and found nothing.
        match add_realdebrid(client, magnet, hash.as_deref(), !precheck_failed, cancel).await {
            Ok(torrent_ref) => torrent_ref,
            Err(outcome) => return outcome,
        }
    };

    // Arm dropped-future cleanup for a flow-created torrent the
    // moment ownership is established (synchronously after the
    // add response — no await between, so no drop window).
    let mut guard = match &torrent_ref {
        TorrentRef::Owned(created) if created.is_flow_created() => {
            Some(CleanupGuard::arm(client.clone(), created.clone()))
        }
        _ => None,
    };

    let outcome = realdebrid_inner(client, torrent_ref.torrent_id(), plan, cancel).await;

    // Normal completion reached: disarm the watchdog first so
    // the inline cleanup below is exactly one DELETE, and the
    // success path deletes nothing.
    if let Some(guard) = &mut guard {
        guard.disarm();
    }
    if !outcome.is_success() {
        if let TorrentRef::Owned(created) = &torrent_ref {
            // Exactly one cleanup attempt, gate-checked inside
            // the client (a mid-flow gate flip refuses it too).
            // Errors are ignored, like Kotlin's runCatching.
            let _ = client.delete_torrent(created).await;
        }
    }
    outcome
}

/// Add a magnet, with the timeout rule: check for duplicates
/// before concluding — never blind-retry the add.
/// `mark_flow_created` records whether a successful add response
/// is ours to delete on failure (false when the pre-add check
/// failed, so ownership is unproven). A torrent merely *found*
/// after a timeout is never flow-owned: the provider response
/// does not prove we created it (an external add of the same
/// hash between the pre-check and the re-list is
/// indistinguishable), so it is treated as pre-existing.
async fn add_realdebrid<H: ruvio_net::HttpClient>(
    client: &RealDebridApiClient<H>,
    magnet: &str,
    hash: Option<&str>,
    mark_flow_created: bool,
    _cancel: &CancelToken,
) -> Result<TorrentRef, DebridResolveOutcome> {
    use DebridResolveOutcome as Outcome;
    match client.add_magnet(magnet).await {
        Ok(created) => Ok(TorrentRef::Owned(CreatedTorrent::new(
            "realdebrid",
            created.torrent_id().to_string(),
            mark_flow_created,
        ))),
        Err(DebridError::Timeout) => {
            // The add may have landed server-side: look before
            // doing anything else, and do not re-add.
            let found = match hash {
                Some(h) => client.find_torrent_by_hash(h).await,
                None => Ok(None),
            };
            match found {
                Ok(Some(item)) if !item.id.trim().is_empty() => {
                    // Found, but ownership unproven (could be an
                    // external add of the same hash): never delete.
                    Ok(TorrentRef::Existing(ExistingTorrent::new(
                        "realdebrid",
                        item.id,
                    )))
                }
                _ => Err(Outcome::Error),
            }
        }
        Err(DebridError::Unauthorized) => Err(Outcome::Error),
        Err(DebridError::MutationsDisabled) => Err(Outcome::Stale),
        Err(DebridError::Transport(_)) => Err(Outcome::Error),
        Err(_) => Err(Outcome::Stale),
    }
}

async fn realdebrid_inner<H: ruvio_net::HttpClient>(
    client: &RealDebridApiClient<H>,
    torrent_id: &str,
    plan: &ResolvePlan,
    cancel: &CancelToken,
) -> DebridResolveOutcome {
    use DebridResolveOutcome as Outcome;
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let info_before = match client.torrent_info(torrent_id).await {
        Ok(info) => info,
        Err(_) => return Outcome::Stale,
    };
    let Some(file) = select_real_debrid_file(
        &info_before.files,
        &plan.client_resolve,
        plan.season,
        plan.episode,
    ) else {
        return Outcome::Stale;
    };
    let file_id = file.id.to_string();
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    // selectFiles: HTTP 202 (accepted) counts as success.
    if client.select_files(torrent_id, &file_id).await.is_err() {
        return Outcome::Stale;
    }
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let info_after = match client.torrent_info(torrent_id).await {
        Ok(info) => info,
        Err(_) => return Outcome::Stale,
    };
    if !info_after
        .status
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("downloaded"))
        .unwrap_or(false)
    {
        return Outcome::Stale;
    }
    let Some(link) = first_download_link(&info_after) else {
        return Outcome::Stale;
    };
    if cancel.is_cancelled() {
        return Outcome::Error;
    }
    let unrestrict = match client.unrestrict_link(&link).await {
        Ok(out) => out,
        Err(_) => return Outcome::Stale,
    };
    let Some(url) = unrestrict.download.filter(|s| !s.trim().is_empty()) else {
        return Outcome::Stale;
    };
    let display = file.display_name();
    Outcome::success(
        url,
        unrestrict
            .filename
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                if display.trim().is_empty() {
                    None
                } else {
                    Some(display)
                }
            }),
        unrestrict.filesize.or(Some(file.bytes)),
    )
}

fn first_download_link(info: &crate::clients::RealDebridTorrentInfo) -> Option<String> {
    info.links.iter().find(|l| !l.trim().is_empty()).cloned()
}

// ---------------------------------------------------------------------
// Instant playback preparer
// ---------------------------------------------------------------------

/// Budget state: sliding windows mirroring Kotlin's minute/hour
/// deques (prune entries older than the window, strict `<`).
#[derive(Default)]
struct BudgetState {
    minute: VecDeque<u64>,
    hour: VecDeque<u64>,
}

/// Background instant-playback preparation (Kotlin
/// `DirectDebridStreamPreparer`): double-gated (mutations on AND
/// `limit > 0`), prioritized candidates, shared background
/// budget. Library API only — returns prepared stream copies for
/// the caller to swap into its stream list.
pub struct InstantPlaybackPreparer<H> {
    resolver: Arc<DebridPlaybackResolver<H>>,
    gate: Arc<dyn MutationGate>,
    budget: Mutex<BudgetState>,
}

impl<H> InstantPlaybackPreparer<H> {
    pub fn new(resolver: Arc<DebridPlaybackResolver<H>>, gate: Arc<dyn MutationGate>) -> Self {
        Self {
            resolver,
            gate,
            budget: Mutex::new(BudgetState::default()),
        }
    }
}

impl<H: ruvio_net::HttpClient + Send + Sync + 'static> InstantPlaybackPreparer<H> {
    /// Prepare up to `limit` streams. `auto_play_key` is the
    /// `preparation_key` of the autoplay-selected stream (that
    /// candidate goes first); `regex_pattern` (case-insensitive)
    /// promotes matching candidates next, like Kotlin.
    pub async fn prepare(
        &self,
        streams: &[StreamItem],
        season: Option<i64>,
        episode: Option<i64>,
        limit: i64,
        auto_play_key: Option<&str>,
        regex_pattern: Option<&str>,
        cancel: &CancelToken,
    ) -> Vec<StreamItem> {
        if limit <= 0 {
            return Vec::new();
        }
        // Double gate (1/2): mutations must be allowed. The
        // resolver re-checks before every mutating request, so a
        // mid-prepare flip stops later candidates too.
        if !self.gate.account_mutations_allowed().await {
            return Vec::new();
        }
        let candidates = prioritize_candidates(streams, limit, auto_play_key, regex_pattern);
        let mut prepared = Vec::new();
        for stream in candidates {
            if cancel.is_cancelled() {
                break;
            }
            if let Some(cached) = self
                .resolver
                .cached_playable_stream(stream, season, episode)
            {
                prepared.push(cached);
                continue;
            }
            if !self.consume_budget() {
                break;
            }
            if !self.gate.account_mutations_allowed().await {
                break;
            }
            let outcome = self
                .resolver
                .resolve(stream, season, episode, false, cancel)
                .await;
            if outcome.is_success() {
                prepared.push(apply_outcome(stream, &outcome));
            }
        }
        prepared
    }

    fn consume_budget(&self) -> bool {
        let now = self.resolver.now_ms();
        let mut budget = self.budget.lock().unwrap();
        prune_window(&mut budget.minute, now, MINUTE_MS);
        prune_window(&mut budget.hour, now, HOUR_MS);
        if budget.minute.len() >= MAX_PREPARES_PER_MINUTE
            || budget.hour.len() >= MAX_PREPARES_PER_HOUR
        {
            false
        } else {
            budget.minute.push_back(now);
            budget.hour.push_back(now);
            true
        }
    }
}

fn prune_window(window: &mut VecDeque<u64>, now: u64, span_ms: u64) {
    let cutoff = now.saturating_sub(span_ms);
    while window.front().map(|t| *t < cutoff).unwrap_or(false) {
        window.pop_front();
    }
}

/// Kotlin `preparationKey()` for a stream.
pub fn preparation_key(stream: &StreamItem) -> String {
    if let Some(resolve) = &stream.client_resolve {
        return [
            resolve.service.as_deref().unwrap_or("").to_lowercase(),
            resolve.info_hash.as_deref().unwrap_or("").to_lowercase(),
            resolve.file_idx.map(|v| v.to_string()).unwrap_or_default(),
            resolve.filename.as_deref().unwrap_or("").to_lowercase(),
            resolve.torrent_name.as_deref().unwrap_or("").to_lowercase(),
            resolve.magnet_uri.as_deref().unwrap_or("").to_lowercase(),
        ]
        .join("|");
    }
    [
        stream.addon_id.to_lowercase(),
        stream.info_hash.as_deref().unwrap_or("").to_lowercase(),
        stream.file_idx.map(|v| v.to_string()).unwrap_or_default(),
        stream
            .behavior_hints
            .filename
            .as_deref()
            .unwrap_or("")
            .to_lowercase(),
        stream.playable_direct_url().unwrap_or_default().to_lowercase(),
        stream.name.as_deref().unwrap_or("").to_lowercase(),
        stream.title.as_deref().unwrap_or("").to_lowercase(),
    ]
    .join("|")
}

fn searchable_text(stream: &StreamItem) -> String {
    format!(
        "{} {} {} {} {}",
        stream.addon_name,
        stream.name.as_deref().unwrap_or(""),
        stream.title.as_deref().unwrap_or(""),
        stream.description.as_deref().unwrap_or(""),
        stream.playable_direct_url().unwrap_or_default()
    )
}

fn prioritize_candidates<'a>(
    streams: &'a [StreamItem],
    limit: i64,
    auto_play_key: Option<&str>,
    regex_pattern: Option<&str>,
) -> Vec<&'a StreamItem> {
    if limit <= 0 {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates: Vec<&StreamItem> = streams
        .iter()
        .filter(|stream| {
            stream.playable_direct_url().is_none()
                && stream.is_addon_debrid_candidate()
                && (stream.is_direct_debrid_stream()
                    || stream.is_cached_debrid_torrent_stream())
        })
        .filter(|stream| seen.insert(preparation_key(stream)))
        .collect();
    if candidates.is_empty() {
        return candidates;
    }

    let mut prioritized: Vec<&StreamItem> = Vec::new();
    let take_matching = |pred: &dyn Fn(&StreamItem) -> bool,
                         prioritized: &mut Vec<&'a StreamItem>,
                         candidates: &[&'a StreamItem]| {
        for candidate in candidates.iter() {
            let key = preparation_key(candidate);
            if prioritized.iter().any(|p| preparation_key(p) == key) {
                continue;
            }
            if pred(candidate) {
                prioritized.push(candidate);
            }
        }
    };

    if let Some(auto_key) = auto_play_key {
        take_matching(&|s| preparation_key(s) == auto_key, &mut prioritized, &candidates);
    }
    if let Some(pattern) = regex_pattern {
        if let Ok(regex) = regex::RegexBuilder::new(pattern.trim())
            .case_insensitive(true)
            .build()
        {
            take_matching(
                &|s| regex.is_match(&searchable_text(s)),
                &mut prioritized,
                &candidates,
            );
        }
    }
    take_matching(&|_| true, &mut prioritized, &candidates);
    candidates.clear();
    prioritized.truncate(limit as usize);
    prioritized
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::{
        PremiumizeApiClient, RealDebridApiClient, StaticMutationGate, TorboxApiClient,
    };
    use ruvio_models::StreamClientResolve;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use std::sync::atomic::AtomicU64;

    const KEY: &str = "SENTINELKEY";
    const HASH: &str = "abcdef0123456789abcdef0123456789abcdef01";
    const MAGNET: &str =
        "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01&tr=udp%3A%2F%2Ftracker.example%3A1337";

    #[derive(Clone)]
    struct AtomicGate(Arc<AtomicBool>);

    impl AtomicGate {
        fn new(v: bool) -> Self {
            Self(Arc::new(AtomicBool::new(v)))
        }
        fn set(&self, v: bool) {
            self.0.store(v, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl MutationGate for AtomicGate {
        async fn account_mutations_allowed(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn fake_clock(start: u64) -> (Arc<dyn Fn() -> u64 + Send + Sync>, Arc<AtomicU64>) {
        let now = Arc::new(AtomicU64::new(start));
        let cloned = now.clone();
        (
            Arc::new(move || cloned.load(Ordering::SeqCst)),
            now,
        )
    }

    fn client_resolve_stream(service: &str) -> StreamItem {
        StreamItem {
            addon_id: "addon:test".to_string(),
            client_resolve: Some(StreamClientResolve {
                resolve_type: Some("debrid".to_string()),
                service: Some(service.to_string()),
                info_hash: Some(HASH.to_string()),
                is_cached: Some(true),
                sources: vec!["udp://tracker.example:1337".to_string()],
                filename: Some("movie.mkv".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn torbox_resolver(
        mock: Arc<MockHttpClient>,
        gate: Arc<dyn MutationGate>,
    ) -> DebridPlaybackResolver<Arc<MockHttpClient>> {
        DebridPlaybackResolver::new(
            Some(TorboxApiClient::new(mock, KEY, gate)),
            None,
            None,
            fake_clock(1_000_000).0,
        )
    }

    fn rd_resolver(
        mock: Arc<MockHttpClient>,
        gate: Arc<dyn MutationGate>,
    ) -> DebridPlaybackResolver<Arc<MockHttpClient>> {
        DebridPlaybackResolver::new(
            None,
            None,
            Some(RealDebridApiClient::new(mock, KEY, gate)),
            fake_clock(1_000_000).0,
        )
    }

    fn pm_resolver(
        mock: Arc<MockHttpClient>,
        gate: Arc<dyn MutationGate>,
    ) -> DebridPlaybackResolver<Arc<MockHttpClient>> {
        DebridPlaybackResolver::new(
            None,
            Some(PremiumizeApiClient::new(mock, KEY, gate)),
            None,
            fake_clock(1_000_000).0,
        )
    }

    fn allow() -> Arc<dyn MutationGate> {
        Arc::new(StaticMutationGate(true))
    }

    fn deny() -> Arc<dyn MutationGate> {
        Arc::new(StaticMutationGate(false))
    }

    fn count_reqs(mock: &MockHttpClient, method: &str, needle: &str) -> usize {
        mock.requests()
            .iter()
            .filter(|r| r.method == method && r.url.contains(needle))
            .count()
    }

    const RD_BASE: &str = "https://api.real-debrid.com/rest/1.0";

    fn rd_routes_success(mock: &MockHttpClient) {
        mock.get(
            &format!("{RD_BASE}/torrents?offset=0&limit=100"),
            CannedResponse::json(200, &serde_json::json!([])),
        );
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"})),
        );
        mock.get(
            &format!("{RD_BASE}/torrents/info/X1"),
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "id": "X1",
                    "status": "downloaded",
                    "links": ["https://dl.example/f.mkv"],
                    "files": [{"id": 1, "path": "/movie.mkv", "bytes": 10, "selected": 1}]
                }),
            ),
        );
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/selectFiles/X1"),
            CannedResponse::text(202, ""),
        );
        mock.route(
            "POST",
            &format!("{RD_BASE}/unrestrict/link"),
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "download": "https://cdn.example/f.mkv",
                    "filename": "f.mkv",
                    "filesize": 10
                }),
            ),
        );
    }

    #[tokio::test]
    async fn torbox_chain_success_in_order() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/createtorrent",
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": {"torrent_id": 55}}),
            ),
        );
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?id=55&bypass_cache=true",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": {"id": 55, "files": [
                        {"id": 1, "name": "movie.mkv", "size": 100},
                        {"id": 2, "name": "other.mkv", "size": 50}
                    ]}
                }),
            ),
        );
        let mint_url = format!(
            "https://api.torbox.app/v1/api/torrents/requestdl?token={KEY}&torrent_id=55&file_id=1&zip_link=false&redirect=false&append_name=false"
        );
        mock.get(
            &mint_url,
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": "https://dl.example/movie.mkv"}),
            ),
        );
        let resolver = torbox_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("torbox"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(
            outcome,
            DebridResolveOutcome::Success {
                url: "https://dl.example/movie.mkv".to_string(),
                filename: Some("movie.mkv".to_string()),
                video_size: Some(100),
            }
        );
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 3);
        assert!(reqs[0].url.contains("createtorrent"), "{}", reqs[0].url);
        assert!(reqs[1].url.contains("mylist?id=55"), "{}", reqs[1].url);
        assert!(reqs[2].url.contains("requestdl"), "{}", reqs[2].url);
    }

    #[tokio::test]
    async fn torbox_gate_off_zero_requests_stale() {
        let mock = Arc::new(MockHttpClient::new());
        let resolver = torbox_resolver(mock.clone(), deny());
        let outcome = resolver
            .resolve(&client_resolve_stream("torbox"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        assert!(mock.requests().is_empty(), "gate off must issue zero requests");
    }

    #[tokio::test]
    async fn torbox_create_409_not_cached_and_401_error() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/createtorrent",
            CannedResponse::json(409, &serde_json::json!({"success": false})),
        );
        let resolver = torbox_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("torbox"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::NotCached);
        assert_eq!(mock.requests().len(), 1);

        let mock2 = Arc::new(MockHttpClient::new());
        mock2.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/createtorrent",
            CannedResponse::text(401, "bad key"),
        );
        let resolver2 = torbox_resolver(mock2.clone(), allow());
        let outcome2 = resolver2
            .resolve(&client_resolve_stream("torbox"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome2, DebridResolveOutcome::Error);
    }

    #[tokio::test]
    async fn torbox_create_timeout_checks_duplicates_never_retries() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/createtorrent",
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": {"torrent_id": 77}}),
            )
            .delay(Duration::from_secs(90)),
        );
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?offset=0&limit=100",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": [{"id": 77, "hash": HASH, "name": "movie.mkv"}]
                }),
            ),
        );
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?id=77&bypass_cache=true",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": {"id": 77, "files": [{"id": 3, "name": "movie.mkv", "size": 100}]}
                }),
            ),
        );
        let mint_url = format!(
            "https://api.torbox.app/v1/api/torrents/requestdl?token={KEY}&torrent_id=77&file_id=3&zip_link=false&redirect=false&append_name=false"
        );
        mock.get(
            &mint_url,
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": "https://dl.example/movie.mkv"}),
            ),
        );
        let resolver = torbox_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("torbox"), None, None, false, &CancelToken::new())
            .await;
        assert!(outcome.is_success(), "{outcome:?}");
        assert_eq!(
            count_reqs(&mock, "POST", "createtorrent"),
            1,
            "timed-out add must never blind-retry"
        );
    }

    #[tokio::test]
    async fn torbox_create_timeout_absent_duplicate_fails_without_retry() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/createtorrent",
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": {"torrent_id": 77}}),
            )
            .delay(Duration::from_secs(90)),
        );
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?offset=0&limit=100",
            CannedResponse::json(200, &serde_json::json!({"success": true, "data": []})),
        );
        let resolver = torbox_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("torbox"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Error);
        assert_eq!(count_reqs(&mock, "POST", "createtorrent"), 1);
        assert_eq!(count_reqs(&mock, "GET", "requestdl"), 0);
    }

    #[tokio::test]
    async fn rd_chain_success_never_deletes() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        let resolver = rd_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(
            outcome,
            DebridResolveOutcome::Success {
                url: "https://cdn.example/f.mkv".to_string(),
                filename: Some("f.mkv".to_string()),
                video_size: Some(10),
            }
        );
        assert_eq!(count_reqs(&mock, "DELETE", "torrents/delete"), 0, "success must not delete");
        // Order: dup-check, add, info, select, info, unrestrict.
        let reqs = mock.requests();
        assert!(reqs[0].url.contains("/torrents?offset="), "{}", reqs[0].url);
        assert!(reqs[1].url.contains("addMagnet"), "{}", reqs[1].url);
    }

    #[tokio::test]
    async fn rd_failure_after_add_deletes_created_exactly_once() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        // Break selectFiles.
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/selectFiles/X1"),
            CannedResponse::text(500, "boom"),
        );
        mock.route(
            "DELETE",
            &format!("{RD_BASE}/torrents/delete/X1"),
            CannedResponse::text(204, ""),
        );
        let resolver = rd_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        assert_eq!(count_reqs(&mock, "DELETE", "torrents/delete/X1"), 1);
        assert_eq!(count_reqs(&mock, "POST", "unrestrict/link"), 0);
    }

    #[tokio::test]
    async fn rd_preexisting_torrent_is_never_deleted_and_skips_add() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        // Pre-existing torrent with our hash; unrestrict fails.
        mock.get(
            &format!("{RD_BASE}/torrents?offset=0&limit=100"),
            CannedResponse::json(
                200,
                &serde_json::json!([{"id": "PRE1", "hash": HASH, "status": "downloaded"}]),
            ),
        );
        mock.get(
            &format!("{RD_BASE}/torrents/info/PRE1"),
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "id": "PRE1",
                    "status": "downloaded",
                    "links": ["https://dl.example/f.mkv"],
                    "files": [{"id": 1, "path": "/f.mkv", "bytes": 10, "selected": 1}]
                }),
            ),
        );
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/selectFiles/PRE1"),
            CannedResponse::text(500, "boom"),
        );
        let resolver = rd_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        assert_eq!(count_reqs(&mock, "POST", "addMagnet"), 0, "existing torrent: no add");
        assert_eq!(
            count_reqs(&mock, "DELETE", "torrents/delete"),
            0,
            "a torrent the account already had must never be deleted"
        );
    }

    #[tokio::test]
    async fn rd_add_timeout_found_torrent_is_not_treated_as_owned() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        // addMagnet times out (but landed server-side as X1);
        // the post-timeout duplicate check finds it.
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_secs(90)),
        );
        // Duplicate check answers per stage: empty before the add,
        // our timed-out add present afterwards.
        mock.route_sequence(
            "GET",
            &format!("{RD_BASE}/torrents?offset=0&limit=100"),
            vec![
                CannedResponse::json(200, &serde_json::json!([])),
                CannedResponse::json(
                    200,
                    &serde_json::json!([{"id": "X1", "hash": HASH, "status": "downloaded"}]),
                ),
            ],
        );
        // Fail selectFiles. The torrent found after the timeout
        // might be an external add of the same hash that landed
        // between the pre-check and the re-list — the provider
        // response does not prove we created it, so it must NOT
        // be deleted (step-4 correction).
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/selectFiles/X1"),
            CannedResponse::text(500, "boom"),
        );
        mock.route(
            "DELETE",
            &format!("{RD_BASE}/torrents/delete/X1"),
            CannedResponse::text(204, ""),
        );
        let resolver = rd_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        assert_eq!(
            count_reqs(&mock, "POST", "addMagnet"),
            1,
            "no blind retry after add timeout"
        );
        assert_eq!(
            count_reqs(&mock, "DELETE", "torrents/delete/X1"),
            0,
            "a torrent found after a timeout is not proven flow-owned: never delete"
        );
    }

    #[tokio::test]
    async fn rd_add_timeout_recovers_and_succeeds_without_delete() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_secs(90)),
        );
        mock.route_sequence(
            "GET",
            &format!("{RD_BASE}/torrents?offset=0&limit=100"),
            vec![
                CannedResponse::json(200, &serde_json::json!([])),
                CannedResponse::json(
                    200,
                    &serde_json::json!([{"id": "X1", "hash": HASH, "status": "downloaded"}]),
                ),
            ],
        );
        let resolver = rd_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &CancelToken::new())
            .await;
        assert!(outcome.is_success(), "{outcome:?}");
        assert_eq!(count_reqs(&mock, "POST", "addMagnet"), 1);
        assert_eq!(count_reqs(&mock, "DELETE", "torrents/delete"), 0);
    }

    #[tokio::test]
    async fn rd_add_timeout_absent_duplicate_fails_without_retry() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_secs(90)),
        );
        // List stays empty (pre-check + post-timeout check agree).
        let resolver = rd_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Error);
        assert_eq!(count_reqs(&mock, "POST", "addMagnet"), 1);
        assert_eq!(count_reqs(&mock, "DELETE", "torrents/delete"), 0);
    }

    #[tokio::test]
    async fn rd_gate_off_allows_only_readonly_duplicate_check() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        let resolver = rd_resolver(mock.clone(), deny());
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        let reqs = mock.requests();
        assert_eq!(reqs.len(), 1, "only the read-only duplicate check may run: {reqs:?}");
        assert_eq!(reqs[0].method, "GET");
        assert!(reqs[0].url.contains("/torrents?offset="));
    }

    #[tokio::test]
    async fn rd_gate_flip_mid_flow_stops_all_further_mutations() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_millis(120)),
        );
        mock.route(
            "DELETE",
            &format!("{RD_BASE}/torrents/delete/X1"),
            CannedResponse::text(204, ""),
        );
        let gate = AtomicGate::new(true);
        let resolver = rd_resolver(mock.clone(), Arc::new(gate.clone()));
        let stream = client_resolve_stream("realdebrid");
        let handle = tokio::spawn(async move {
            resolver
                .resolve(&stream, None, None, false, &CancelToken::new())
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        gate.set(false);
        let outcome = handle.await.unwrap();
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        assert_eq!(count_reqs(&mock, "POST", "addMagnet"), 1, "add passed the gate before the flip");
        assert_eq!(count_reqs(&mock, "POST", "selectFiles"), 0, "gate checked before selectFiles");
        assert_eq!(count_reqs(&mock, "DELETE", "torrents/delete"), 0, "cleanup also gate-refused");
        assert_eq!(count_reqs(&mock, "POST", "unrestrict/link"), 0);
    }

    #[tokio::test]
    async fn rd_cancellation_after_add_cleans_up_created_torrent() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_millis(120)),
        );
        mock.route(
            "DELETE",
            &format!("{RD_BASE}/torrents/delete/X1"),
            CannedResponse::text(204, ""),
        );
        let resolver = rd_resolver(mock.clone(), allow());
        let cancel = CancelToken::new();
        let cancel2 = cancel.clone();
        let stream = client_resolve_stream("realdebrid");
        let handle = tokio::spawn(async move {
            resolver
                .resolve(&stream, None, None, false, &cancel2)
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel.cancel();
        let outcome = handle.await.unwrap();
        assert_eq!(outcome, DebridResolveOutcome::Error);
        assert_eq!(
            count_reqs(&mock, "DELETE", "torrents/delete/X1"),
            1,
            "cancellation after add must clean up our torrent"
        );
        assert_eq!(count_reqs(&mock, "POST", "selectFiles"), 0);
    }

    /// Dropping the resolve future after a successful add must
    /// still clean up the flow-created torrent (watchdog guard),
    /// exactly once, with the flow's own key.
    #[tokio::test]
    async fn rd_dropped_future_after_add_still_cleans_up() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_millis(120)),
        );
        // torrent_info hangs long enough for the abort to land
        // while the flow is inside the inner stage.
        mock.get(
            &format!("{RD_BASE}/torrents/info/X1"),
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "id": "X1",
                    "status": "downloaded",
                    "links": ["https://dl.example/f.mkv"],
                    "files": [{"id": 1, "path": "/movie.mkv", "bytes": 10, "selected": 1}]
                }),
            )
            .delay(Duration::from_secs(5)),
        );
        mock.route(
            "DELETE",
            &format!("{RD_BASE}/torrents/delete/X1"),
            CannedResponse::text(204, ""),
        );
        let resolver = Arc::new(rd_resolver(mock.clone(), allow()));
        let stream = client_resolve_stream("realdebrid");
        let r = resolver.clone();
        let handle = tokio::spawn(async move {
            r.resolve(&stream, None, None, false, &CancelToken::new()).await
        });
        // Add lands (~120ms), flow enters the hanging info call.
        tokio::time::sleep(Duration::from_millis(400)).await;
        handle.abort();
        // Watchdog should issue exactly one DELETE promptly.
        let mut deletes = 0usize;
        for _ in 0..40 {
            deletes = count_reqs(&mock, "DELETE", "torrents/delete/X1");
            if deletes == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(deletes, 1, "dropped future must still clean up our torrent");
        assert_eq!(count_reqs(&mock, "POST", "selectFiles"), 0);
        assert_eq!(count_reqs(&mock, "POST", "addMagnet"), 1);
    }

    /// Profile switch while a flow is running: the flow keeps
    /// its captured (profile 1) key and gate — the switch to
    /// profile 2 mid-flow neither changes the key on later
    /// requests nor hijacks cleanup. Cleanup uses profile 1's
    /// key, never profile 2's.
    #[tokio::test]
    async fn rd_profile_switch_mid_flow_keeps_captured_key_and_cleanup() {
        use crate::settings::DebridSettingsRepository;
        use ruvio_storage::{InMemorySecureStore, MemoryStore};

        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_millis(150)),
        );
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/selectFiles/X1"),
            CannedResponse::text(500, "boom"),
        );
        mock.route(
            "DELETE",
            &format!("{RD_BASE}/torrents/delete/X1"),
            CannedResponse::text(204, ""),
        );

        let repo1 = DebridSettingsRepository::new(
            Arc::new(MemoryStore::new()),
            Arc::new(InMemorySecureStore::default()),
            1,
        );
        repo1.set_provider_api_key("realdebrid", "PROFILE1KEY").await.unwrap();
        repo1.set_allow_account_mutations(true).await.unwrap();
        let repo2 = DebridSettingsRepository::new(
            Arc::new(MemoryStore::new()),
            Arc::new(InMemorySecureStore::default()),
            2,
        );
        repo2.set_provider_api_key("realdebrid", "PROFILE2KEY").await.unwrap();
        repo2.set_allow_account_mutations(false).await.unwrap();

        let resolver1 = Arc::new(DebridPlaybackResolver::new(
            None,
            None,
            Some(RealDebridApiClient::new(
                mock.clone(),
                repo1.api_key_for("realdebrid").await.unwrap(),
                Arc::new(crate::clients::SettingsMutationGate::new(repo1.clone())),
            )),
            fake_clock(3_000_000).0,
        ));
        let stream = client_resolve_stream("realdebrid");
        let r = resolver1.clone();
        let handle = tokio::spawn(async move {
            r.resolve(&stream, None, None, false, &CancelToken::new()).await
        });
        // Switch happens while the profile-1 flow is in flight.
        tokio::time::sleep(Duration::from_millis(50)).await;
        repo2.set_provider_api_key("realdebrid", "PROFILE2KEY-CHANGED").await.unwrap();
        repo2.set_allow_account_mutations(true).await.unwrap();
        let outcome = handle.await.unwrap();
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        assert_eq!(count_reqs(&mock, "DELETE", "torrents/delete/X1"), 1);
        for req in mock.requests() {
            for (_, v) in &req.headers {
                assert!(
                    !v.contains("PROFILE2"),
                    "profile 2 key must never appear in a profile 1 flow: {v:?} {}",
                    req.url
                );
            }
        }
        let all_requests = mock.requests();
        let delete_req = all_requests
            .iter()
            .find(|r| r.method == "DELETE")
            .expect("cleanup delete recorded");
        assert!(
            delete_req
                .headers
                .iter()
                .any(|(n, v)| n == "Authorization" && v == "Bearer PROFILE1KEY"),
            "cleanup must use the flow profile's key: {:?}",
            delete_req.headers
        );
    }

    // --- Magnet builder (DebridMagnetBuilderTest, executed Kotlin) ---

    fn magnet_stream(url: Option<&str>, info_hash: Option<&str>) -> StreamItem {
        StreamItem {
            url: url.map(str::to_string),
            info_hash: info_hash.map(str::to_string),
            addon_name: "TestAddon".into(),
            addon_id: "test.addon".into(),
            ..Default::default()
        }
    }

    #[test]
    fn magnet_from_torrent_scheme_url() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            magnet_from_stream(&magnet_stream(Some(&format!("torrent://{hash}")), None)),
            Some(format!("magnet:?xt=urn:btih:{hash}"))
        );
    }

    #[test]
    fn magnet_from_info_hash_field() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            magnet_from_stream(&magnet_stream(None, Some(hash))),
            Some(format!("magnet:?xt=urn:btih:{hash}"))
        );
    }

    #[test]
    fn magnet_existing_passthrough() {
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Test";
        assert_eq!(
            magnet_from_stream(&magnet_stream(Some(magnet), None)),
            Some(magnet.to_string())
        );
    }

    #[test]
    fn magnet_torrent_null_sentinel_none() {
        assert_eq!(magnet_from_stream(&magnet_stream(Some("torrent://null"), None)), None);
    }

    #[test]
    fn magnet_plain_http_none() {
        assert_eq!(
            magnet_from_stream(&magnet_stream(Some("https://cdn.example.com/video.mp4"), None)),
            None
        );
    }

    #[test]
    fn magnet_dn_and_trackers_encoded_and_normalized() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let mut stream = magnet_stream(None, Some(hash));
        stream.behavior_hints.filename = Some(" My File [2024].mkv ".into());
        stream.sources = vec![
            "tracker:udp://tracker.example:1337/announce".into(),
            "dht:ignored".into(),
            " udp://tracker2.example/announce ".into(),
            "tracker:udp://tracker.example:1337/announce".into(),
        ];
        assert_eq!(
            magnet_from_stream(&stream),
            Some(format!(
                "magnet:?xt=urn:btih:{hash}&dn=My%20File%20%5B2024%5D.mkv&tr=udp%3A%2F%2Ftracker.example%3A1337%2Fannounce&tr=udp%3A%2F%2Ftracker2.example%2Fannounce"
            ))
        );
    }

    #[tokio::test]
    async fn cancel_before_start_zero_requests() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        let resolver = rd_resolver(mock.clone(), allow());
        let cancel = CancelToken::new();
        cancel.cancel();
        let outcome = resolver
            .resolve(&client_resolve_stream("realdebrid"), None, None, false, &cancel)
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Error);
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn premiumize_chain_success_and_cache_miss() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://www.premiumize.me/api/transfer/directdl",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "status": "success",
                    "content": [
                        {"path": "/movie.mkv", "size": 100, "link": "https://pm.example/movie.mkv"},
                        {"path": "/notes.txt", "size": 1, "link": "https://pm.example/notes.txt"}
                    ]
                }),
            ),
        );
        let resolver = pm_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("premiumize"), None, None, false, &CancelToken::new())
            .await;
        assert!(outcome.is_success(), "{outcome:?}");
        mock.route(
            "POST",
            "https://www.premiumize.me/api/transfer/directdl",
            CannedResponse::json(
                200,
                &serde_json::json!({"status": "error", "message": "not cached on premiumize servers"}),
            ),
        );
        let outcome2 = resolver
            .resolve(&client_resolve_stream("premiumize"), None, None, true, &CancelToken::new())
            .await;
        assert_eq!(outcome2, DebridResolveOutcome::NotCached);
    }

    #[tokio::test]
    async fn premiumize_gate_off_zero_requests() {
        let mock = Arc::new(MockHttpClient::new());
        let resolver = pm_resolver(mock.clone(), deny());
        let outcome = resolver
            .resolve(&client_resolve_stream("premiumize"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(outcome, DebridResolveOutcome::Stale);
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn premiumize_timeout_probes_duplicate_without_retry() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://www.premiumize.me/api/transfer/directdl",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "status": "success",
                    "content": [{"path": "/movie.mkv", "size": 100, "link": "https://pm.example/movie.mkv"}]
                }),
            )
            .delay(Duration::from_secs(90)),
        );
        mock.get(
            "https://www.premiumize.me/api/item/listall",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "status": "success",
                    "files": [{"id": "i1", "name": "movie.mkv", "link": MAGNET}]
                }),
            ),
        );
        let resolver = pm_resolver(mock.clone(), allow());
        let outcome = resolver
            .resolve(&client_resolve_stream("premiumize"), None, None, false, &CancelToken::new())
            .await;
        assert_eq!(
            outcome,
            DebridResolveOutcome::Success {
                url: MAGNET.to_string(),
                filename: Some("movie.mkv".to_string()),
                video_size: None,
            }
        );
        assert_eq!(count_reqs(&mock, "POST", "directdl"), 1, "no blind retry");
    }

    #[tokio::test]
    async fn successful_resolve_is_cached_and_force_refresh_evicts() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        let (clock, now) = fake_clock(1_000_000);
        let resolver = DebridPlaybackResolver::new(
            None,
            None,
            Some(RealDebridApiClient::new(mock.clone(), KEY, allow())),
            clock,
        );
        let stream = client_resolve_stream("realdebrid");
        let first = resolver.resolve(&stream, None, None, false, &CancelToken::new()).await;
        assert!(first.is_success());
        let count_after_first = mock.requests().len();
        let second = resolver.resolve(&stream, None, None, false, &CancelToken::new()).await;
        assert_eq!(second, first);
        assert_eq!(mock.requests().len(), count_after_first, "cache hit: no HTTP");

        // TTL expiry (15 min) forces a fresh resolve.
        now.store(1_000_000 + RESOLVE_CACHE_TTL_MS + 1, Ordering::SeqCst);
        let third = resolver.resolve(&stream, None, None, false, &CancelToken::new()).await;
        assert!(third.is_success());
        assert!(mock.requests().len() > count_after_first, "expired TTL must re-resolve");

        // forceRefresh evicts even inside TTL.
        let count = mock.requests().len();
        let fourth = resolver.resolve(&stream, None, None, true, &CancelToken::new()).await;
        assert!(fourth.is_success());
        assert!(mock.requests().len() > count, "forceRefresh must re-resolve");
    }

    #[tokio::test]
    async fn concurrent_resolves_dedupe_to_one_flow() {
        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);
        mock.route(
            "POST",
            &format!("{RD_BASE}/torrents/addMagnet"),
            CannedResponse::json(200, &serde_json::json!({"id": "X1"}))
                .delay(Duration::from_millis(120)),
        );
        let resolver = Arc::new(rd_resolver(mock.clone(), allow()));
        let s1 = client_resolve_stream("realdebrid");
        let s2 = client_resolve_stream("realdebrid");
        let r1 = resolver.clone();
        let h1 = tokio::spawn(async move {
            r1.resolve(&s1, None, None, false, &CancelToken::new()).await
        });
        let r2 = resolver.clone();
        let h2 = tokio::spawn(async move {
            r2.resolve(&s2, None, None, false, &CancelToken::new()).await
        });
        let (o1, o2) = (h1.await.unwrap(), h2.await.unwrap());
        assert!(o1.is_success() && o2.is_success(), "{o1:?} {o2:?}");
        assert_eq!(o1, o2);
        assert_eq!(count_reqs(&mock, "POST", "addMagnet"), 1, "in-flight dedupe");
    }

    /// Profile isolation: resolvers built from different
    /// profiles' repositories use only their own key (and their
    /// own gate); a profile switch never leaks the other
    /// profile's key into a flow, and cache keys differ.
    #[tokio::test]
    async fn profile_switch_never_uses_other_profiles_key() {
        use crate::settings::DebridSettingsRepository;
        use ruvio_storage::{InMemorySecureStore, MemoryStore};

        let mock = Arc::new(MockHttpClient::new());
        rd_routes_success(&mock);

        let kv1 = Arc::new(MemoryStore::new());
        let sec1 = Arc::new(InMemorySecureStore::default());
        let repo1 = DebridSettingsRepository::new(kv1, sec1, 1);
        repo1.set_provider_api_key("realdebrid", "PROFILE1KEY").await.unwrap();
        repo1.set_allow_account_mutations(true).await.unwrap();

        let kv2 = Arc::new(MemoryStore::new());
        let sec2 = Arc::new(InMemorySecureStore::default());
        let repo2 = DebridSettingsRepository::new(kv2, sec2, 2);
        repo2.set_provider_api_key("realdebrid", "PROFILE2KEY").await.unwrap();
        repo2.set_allow_account_mutations(false).await.unwrap();

        let resolver1 = DebridPlaybackResolver::new(
            None,
            None,
            Some(RealDebridApiClient::new(
                mock.clone(),
                repo1.api_key_for("realdebrid").await.unwrap(),
                Arc::new(crate::clients::SettingsMutationGate::new(repo1.clone())),
            )),
            fake_clock(2_000_000).0,
        );
        let stream = client_resolve_stream("realdebrid");
        let o1 = resolver1.resolve(&stream, None, None, false, &CancelToken::new()).await;
        assert!(o1.is_success(), "{o1:?}");
        let auths1: Vec<String> = mock
            .requests()
            .iter()
            .flat_map(|r| r.headers.iter().find(|(n, _)| n == "Authorization").map(|(_, v)| v.clone()))
            .collect();
        assert!(!auths1.is_empty());
        assert!(
            auths1.iter().all(|v| v == "Bearer PROFILE1KEY"),
            "profile 1 flow must only use profile 1 key: {auths1:?}"
        );

        // Switch profile: new resolver from profile 2's repo.
        // Its gate is off, and its key differs — no request may
        // carry PROFILE1KEY, and mutations stay blocked.
        let marker = mock.requests().len();
        let resolver2 = DebridPlaybackResolver::new(
            None,
            None,
            Some(RealDebridApiClient::new(
                mock.clone(),
                repo2.api_key_for("realdebrid").await.unwrap(),
                Arc::new(crate::clients::SettingsMutationGate::new(repo2.clone())),
            )),
            fake_clock(2_000_000).0,
        );
        let o2 = resolver2.resolve(&stream, None, None, false, &CancelToken::new()).await;
        assert_eq!(o2, DebridResolveOutcome::Stale, "profile2 gate is off");
        let new_reqs = &mock.requests()[marker..];
        for req in new_reqs {
            for (_, v) in &req.headers {
                assert_ne!(v, "Bearer PROFILE1KEY", "profile leak into profile 2 flow");
            }
            assert!(!req.url.contains("PROFILE1KEY"));
        }
    }

    #[tokio::test]
    async fn availability_tristate() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/checkcached?format=object",
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": {HASH: []}}),
            ),
        );
        let resolver = torbox_resolver(mock.clone(), allow());
        assert_eq!(resolver.is_torbox_cached(HASH).await, Some(true));
        assert_eq!(resolver.is_torbox_cached("0000").await, Some(false));
        assert_eq!(resolver.is_torbox_cached("").await, None);
    }

    fn local_torrent_stream(name: &str) -> StreamItem {
        StreamItem {
            addon_id: "addon:test".to_string(),
            info_hash: Some(HASH.to_string()),
            behavior_hints: ruvio_models::StreamBehaviorHints {
                filename: Some(name.to_string()),
                ..Default::default()
            },
            // Cached state makes it a preparer-eligible local
            // torrent stream (Kotlin eligibility rule).
            debrid_cache_status: Some(ruvio_models::StreamDebridCacheStatus {
                provider_id: "torbox".to_string(),
                provider_name: "Torbox".to_string(),
                state: StreamDebridCacheState::Cached,
                cached_name: None,
                cached_size: None,
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn preparer_double_gate_and_limit() {
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/createtorrent",
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": {"torrent_id": 55}}),
            ),
        );
        mock.get(
            "https://api.torbox.app/v1/api/torrents/mylist?id=55&bypass_cache=true",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": {"id": 55, "files": [{"id": 1, "name": "movie.mkv", "size": 100}]}
                }),
            ),
        );
        let mint_url = format!(
            "https://api.torbox.app/v1/api/torrents/requestdl?token={KEY}&torrent_id=55&file_id=1&zip_link=false&redirect=false&append_name=false"
        );
        mock.get(
            &mint_url,
            CannedResponse::json(
                200,
                &serde_json::json!({"success": true, "data": "https://dl.example/movie.mkv"}),
            ),
        );
        let (clock, _now) = fake_clock(5_000_000);
        let resolver = Arc::new(DebridPlaybackResolver::new(
            Some(TorboxApiClient::new(mock.clone(), KEY, allow())),
            None,
            None,
            clock,
        ));
        let streams = vec![local_torrent_stream("movie.mkv"), local_torrent_stream("movie.mkv")];

        // limit 0 → nothing, no HTTP.
        let prep0 = InstantPlaybackPreparer::new(resolver.clone(), allow());
        let out = prep0.prepare(&streams, None, None, 0, None, None, &CancelToken::new()).await;
        assert!(out.is_empty());
        assert!(mock.requests().is_empty());

        // gate off → nothing, no HTTP.
        let prep_off = InstantPlaybackPreparer::new(resolver.clone(), deny());
        let out = prep_off.prepare(&streams, None, None, 2, None, None, &CancelToken::new()).await;
        assert!(out.is_empty());
        assert!(mock.requests().is_empty());

        // limit 1 → exactly one prepare flow.
        let prep = InstantPlaybackPreparer::new(resolver.clone(), allow());
        let out = prep.prepare(&streams, None, None, 1, None, None, &CancelToken::new()).await;
        assert_eq!(out.len(), 1);
        assert_eq!(count_reqs(&mock, "POST", "createtorrent"), 1);
        assert_eq!(out[0].url.as_deref(), Some("https://dl.example/movie.mkv"));
        assert!(out[0].debrid_resolved);
    }

    #[test]
    fn magnet_building_matches_kotlin_rules() {
        let magnet = build_magnet_uri(
            Some("AB12"),
            &[
                " udp://tracker.example:1337 ".to_string(),
                "dht://node.example".to_string(),
                "tracker:udp://t2.example".to_string(),
                "udp://tracker.example:1337".to_string(),
                "  ".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(
            magnet,
            "magnet:?xt=urn:btih:AB12&tr=udp%3A%2F%2Ftracker.example%3A1337&tr=udp%3A%2F%2Ft2.example"
        );
        assert_eq!(magnet_info_hash(&magnet).as_deref(), Some("AB12"));
        assert!(build_magnet_uri(None, &[]).is_none());
        assert!(build_magnet_uri(Some("  "), &[]).is_none());
    }
}
