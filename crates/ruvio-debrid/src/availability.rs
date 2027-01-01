//! Cache-availability service (Phase 5 step 7, design §3.6).
//! Ports `LocalDebridAvailabilityService.kt` +
//! `LocalDebridService.kt`:
//!
//! - Account selection: settings snapshot must
//!   `can_resolve_playable_links` and the active (preferred)
//!   resolver credential's provider must support
//!   `LocalTorrentCacheCheck` (TorBox/Premiumize; Real-Debrid has
//!   no check). No account ⇒ every entry point is a no-op with
//!   zero HTTP.
//! - `annotate_cached_availability`: one batch check for all
//!   eligible, non-final streams; hits become `Cached` (with
//!   name/size), misses `NotCached`; a failed check marks every
//!   hashed eligible stream `Unknown` (Kotlin behavior,
//!   including overwriting final states). Final states
//!   (`Cached`/`NotCached`) are never re-checked on success.
//! - TorBox alias resolution: TorBox answers with canonical
//!   hashes for alias-indexed requests; missing hashes are
//!   re-fetched singly and mapped back (Kotlin
//!   `resolveTorboxAliasMatches`).
//!
//! Read-only throughout: cache checks are provider queries, the
//! mutations gate is never consulted (but clients are built with
//! the settings gate, so no mutating method could run anyway),
//! and no new mutating calls exist. Groups are mutated in place
//! (Kotlin returns copied lists; Rust has no recomposition
//! identity to preserve).

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use ruvio_net::HttpClient;
use ruvio_models::{
    AddonStreamGroup, DebridProviderCapability, DebridServiceCredential, StreamDebridCacheState,
    StreamDebridCacheStatus, StreamItem, PREMIUMIZE_ID, TORBOX_ID,
};

use crate::clients::{
    MutationGate, PremiumizeApiClient, SettingsMutationGate, TorBoxCachedItem, TorboxApiClient,
};
use crate::settings::DebridSettingsRepository;

/// One cached-hash detail (Kotlin `LocalDebridCachedItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDebridCachedItem {
    pub name: Option<String>,
    pub size: Option<i64>,
}

impl From<TorBoxCachedItem> for LocalDebridCachedItem {
    fn from(item: TorBoxCachedItem) -> Self {
        Self {
            name: item.name,
            size: item.size,
        }
    }
}

/// Cache-availability checks over addon stream groups. Holds the
/// settings repository (fresh snapshot per call, like Kotlin's
/// singleton repository reads) and an HTTP client factory value;
/// provider clients are built per call from the active
/// credential so key/provider switches take effect immediately.
pub struct LocalDebridAvailabilityService<H> {
    repo: DebridSettingsRepository,
    http: H,
}

impl<H: HttpClient + Clone> LocalDebridAvailabilityService<H> {
    pub fn new(repo: DebridSettingsRepository, http: H) -> Self {
        Self { repo, http }
    }

    fn gate(&self) -> Arc<dyn MutationGate> {
        Arc::new(SettingsMutationGate::new(self.repo.clone()))
    }

    /// Kotlin `cacheCheckAccount`: snapshot must resolve playable
    /// links, and the active credential must support local
    /// torrent cache checks. A storage/snapshot failure means no
    /// account (and therefore no HTTP, no annotation).
    pub async fn cache_check_account(&self) -> Option<DebridServiceCredential> {
        let settings = self.repo.snapshot().await.ok()?;
        if !settings.can_resolve_playable_links() {
            return None;
        }
        settings
            .preferred_resolver_service()
            .filter(|c| c.provider.supports(DebridProviderCapability::LocalTorrentCacheCheck))
    }

    /// Kotlin `cacheCheckConfiguration`: identifies the account
    /// behind cache results without embedding the raw key
    /// (`providerId:apiKeyHashCode`, or `"none"`), so a search
    /// checked under another account is never reused. The hash
    /// is Java `String.hashCode` over UTF-16 code units.
    pub async fn cache_check_configuration(&self) -> String {
        match self.cache_check_account().await {
            Some(account) => format!(
                "{}:{}",
                account.provider.id,
                java_string_hash(&account.api_key)
            ),
            None => "none".to_string(),
        }
    }

    /// Kotlin `LocalDebridService.isCached` tri-state: `None` =
    /// unknown (no account, blank hash, or failed check).
    pub async fn is_cached(&self, hash: &str) -> Option<bool> {
        let account = self.cache_check_account().await?;
        let normalized = normalize_single_hash(hash)?;
        self.check_cached(&account, std::slice::from_ref(&normalized))
            .await
            .map(|map| map.contains_key(&normalized))
    }

    /// Kotlin `hasPendingCacheCheck`.
    pub async fn has_pending_cache_check(
        &self,
        groups: &[AddonStreamGroup],
        eligible_group_ids: Option<&HashSet<String>>,
    ) -> bool {
        if self.cache_check_account().await.is_none() {
            return false;
        }
        groups
            .iter()
            .filter(|g| group_eligible(g, eligible_group_ids))
            .flat_map(|g| &g.streams)
            .any(|s| local_availability_hash(s).is_some() && !is_final_state(s))
    }

    /// Kotlin `markChecking`: pending hashed streams become
    /// `Checking` (name/size cleared); `Cached` and hash-less
    /// streams are untouched (a `NotCached` stream goes back to
    /// `Checking`, as in Kotlin).
    pub async fn mark_checking(
        &self,
        groups: &mut [AddonStreamGroup],
        eligible_group_ids: Option<&HashSet<String>>,
    ) {
        let Some(account) = self.cache_check_account().await else {
            return;
        };
        for group in groups.iter_mut().filter(|g| group_eligible(g, eligible_group_ids)) {
            for stream in &mut group.streams {
                if local_availability_hash(stream).is_none()
                    || stream.debrid_cache_status.as_ref().map(|s| s.state)
                        == Some(StreamDebridCacheState::Cached)
                {
                    continue;
                }
                stream.debrid_cache_status =
                    Some(cache_status(&account, StreamDebridCacheState::Checking, None, None));
            }
        }
    }

    /// Kotlin `annotateCachedAvailability`. Batch-checks every
    /// eligible hashed stream not already in a final state; on
    /// success annotates `Cached` (name/size when known) or
    /// `NotCached`; on failure annotates `Unknown` on every
    /// eligible hashed stream — including final-state ones,
    /// exactly as Kotlin does (its failure branch has no
    /// final-state guard).
    pub async fn annotate_cached_availability(
        &self,
        groups: &mut [AddonStreamGroup],
        eligible_group_ids: Option<&HashSet<String>>,
    ) {
        let Some(account) = self.cache_check_account().await else {
            return;
        };
        let mut seen = HashSet::new();
        let mut hashes: Vec<String> = Vec::new();
        for group in groups.iter().filter(|g| group_eligible(g, eligible_group_ids)) {
            for stream in &group.streams {
                if is_final_state(stream) {
                    continue;
                }
                if let Some(hash) = local_availability_hash(stream) {
                    if seen.insert(hash.clone()) {
                        hashes.push(hash);
                    }
                }
            }
        }
        if hashes.is_empty() {
            return;
        }

        let Some(cached) = self.check_cached(&account, &hashes).await else {
            for group in groups.iter_mut().filter(|g| group_eligible(g, eligible_group_ids)) {
                for stream in &mut group.streams {
                    if local_availability_hash(stream).is_some() {
                        stream.debrid_cache_status = Some(cache_status(
                            &account,
                            StreamDebridCacheState::Unknown,
                            None,
                            None,
                        ));
                    }
                }
            }
            return;
        };

        for group in groups.iter_mut().filter(|g| group_eligible(g, eligible_group_ids)) {
            for stream in &mut group.streams {
                let Some(hash) = local_availability_hash(stream) else {
                    continue;
                };
                if is_final_state(stream) {
                    continue;
                }
                stream.debrid_cache_status = Some(match cached.get(&hash) {
                    Some(item) => cache_status(
                        &account,
                        StreamDebridCacheState::Cached,
                        item.name.clone(),
                        item.size,
                    ),
                    None => cache_status(
                        &account,
                        StreamDebridCacheState::NotCached,
                        None,
                        None,
                    ),
                });
            }
        }
    }

    /// Kotlin `LocalDebridService.checkCached` dispatch: TorBox
    /// and Premiumize only; anything else (or any failure) is
    /// `None`, which the Kotlin service annotates as `Unknown`.
    async fn check_cached(
        &self,
        account: &DebridServiceCredential,
        hashes: &[String],
    ) -> Option<BTreeMap<String, LocalDebridCachedItem>> {
        match account.provider.id.as_str() {
            TORBOX_ID => self.check_torbox_cached(account, hashes).await,
            PREMIUMIZE_ID => self.check_premiumize_cached(account, hashes).await,
            _ => None,
        }
    }

    async fn check_torbox_cached(
        &self,
        account: &DebridServiceCredential,
        hashes: &[String],
    ) -> Option<BTreeMap<String, LocalDebridCachedItem>> {
        let normalized = normalize_hash_list(hashes);
        if normalized.is_empty() {
            return Some(BTreeMap::new());
        }
        let client = Arc::new(TorboxApiClient::new(
            self.http.clone(),
            account.api_key.clone(),
            self.gate(),
        ));
        let fetched = client.check_cached_items(&normalized).await.ok()?;
        let fetched: BTreeMap<String, LocalDebridCachedItem> =
            fetched.into_iter().map(|(k, v)| (k, v.into())).collect();
        Some(
            resolve_torbox_alias_matches(fetched, &normalized, |hash| {
                let client = client.clone();
                async move {
                    client
                        .check_cached_items(std::slice::from_ref(&hash))
                        .await
                        .ok()
                        .map(|map| map.into_iter().map(|(k, v)| (k, v.into())).collect())
                }
            })
            .await,
        )
    }

    async fn check_premiumize_cached(
        &self,
        account: &DebridServiceCredential,
        hashes: &[String],
    ) -> Option<BTreeMap<String, LocalDebridCachedItem>> {
        let normalized = normalize_hash_list(hashes);
        if normalized.is_empty() {
            return Some(BTreeMap::new());
        }
        let client = PremiumizeApiClient::new(
            self.http.clone(),
            account.api_key.clone(),
            self.gate(),
        );
        let sources: Vec<String> = normalized
            .iter()
            .map(|hash| format!("magnet:?xt=urn:btih:{hash}"))
            .collect();
        let items = client.check_cache_items(&sources).await.ok()?;
        let mut out = BTreeMap::new();
        for (index, hash) in normalized.iter().enumerate() {
            let Some(item) = items.get(index) else {
                continue;
            };
            if item.cached {
                out.insert(
                    hash.clone(),
                    LocalDebridCachedItem {
                        name: item.filename.clone(),
                        size: item.filesize,
                    },
                );
            }
        }
        Some(out)
    }
}

/// Kotlin `StreamItem.localAvailabilityHash`: the stream's own
/// `infoHash`, trimmed/lowercased, only for installed-addon
/// streams that need local debrid resolve.
pub fn local_availability_hash(stream: &StreamItem) -> Option<String> {
    if !stream.is_installed_addon_stream() || !stream.needs_local_debrid_resolve() {
        return None;
    }
    normalize_single_hash(stream.info_hash.as_deref()?)
}

fn group_eligible(group: &AddonStreamGroup, eligible: Option<&HashSet<String>>) -> bool {
    eligible.map_or(true, |ids| ids.contains(&group.addon_id))
}

fn is_final_state(stream: &StreamItem) -> bool {
    matches!(
        stream.debrid_cache_status.as_ref().map(|s| s.state),
        Some(StreamDebridCacheState::Cached) | Some(StreamDebridCacheState::NotCached)
    )
}

fn cache_status(
    account: &DebridServiceCredential,
    state: StreamDebridCacheState,
    cached_name: Option<String>,
    cached_size: Option<i64>,
) -> StreamDebridCacheStatus {
    StreamDebridCacheStatus {
        provider_id: account.provider.id.clone(),
        provider_name: account.provider.display_name.clone(),
        state,
        cached_name,
        cached_size,
    }
}

fn normalize_single_hash(hash: &str) -> Option<String> {
    let normalized = hash.trim().to_lowercase();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn normalize_hash_list(hashes: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for hash in hashes {
        if let Some(hash) = normalize_single_hash(hash) {
            if seen.insert(hash.clone()) {
                normalized.push(hash);
            }
        }
    }
    normalized
}

/// Java `String.hashCode` (Kotlin `apiKey.hashCode()`): over
/// UTF-16 code units, `h = 31*h + c` with wrapping i32.
fn java_string_hash(value: &str) -> i32 {
    let mut hash: i32 = 0;
    for unit in value.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(unit as i32);
    }
    hash
}

/// TorBox matches hashes through its alternative-hash index and
/// answers with the canonical hash as key, so an alias hit would
/// otherwise read as a cache miss (Kotlin
/// `resolveTorboxAliasMatches`): exact batch answers pass
/// through; a single requested hash maps the sole answer back to
/// it; otherwise each still-missing hash is fetched singly and
/// its first answer recorded under the requested hash. Kotlin
/// fetches concurrently; the outcome is order-independent, so
/// this port fetches sequentially.
pub async fn resolve_torbox_alias_matches<F, Fut>(
    cached: BTreeMap<String, LocalDebridCachedItem>,
    requested_hashes: &[String],
    mut fetch_cached: F,
) -> BTreeMap<String, LocalDebridCachedItem>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Option<BTreeMap<String, LocalDebridCachedItem>>>,
{
    if cached.keys().all(|key| requested_hashes.contains(key)) {
        return cached;
    }
    if requested_hashes.len() == 1 {
        return match cached.values().next() {
            Some(item) => {
                BTreeMap::from([(requested_hashes[0].clone(), item.clone())])
            }
            None => cached,
        };
    }
    let mut resolved = cached;
    for hash in requested_hashes {
        if resolved.contains_key(hash) {
            continue;
        }
        if let Some(map) = fetch_cached(hash.clone()).await {
            if let Some(item) = map.values().next() {
                resolved.insert(hash.clone(), item.clone());
            }
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_net::{CannedResponse, MockHttpClient};
    use ruvio_storage::{InMemorySecureStore, MemoryStore};
    use std::sync::Mutex as StdMutex;

    const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const HASH_C: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const CANONICAL: &str = "7db44b3713094e622246b715de410bb9b6d91230";
    const REQUESTED: &str = "b72ca5570c56c2387526b6aab184f0cf0075cff0";
    const KEY: &str = "SENTINEL-AVAIL-KEY-55";

    fn item(name: &str, size: i64) -> LocalDebridCachedItem {
        LocalDebridCachedItem {
            name: Some(name.to_string()),
            size: Some(size),
        }
    }

    // -- resolveTorboxAliasMatches mirrors (LocalDebridServiceTest)

    #[tokio::test]
    async fn exact_matches_stay_untouched_without_extra_requests() {
        let cached = BTreeMap::from([("abc123".to_string(), item("exact.mkv", 1))]);
        let resolved = resolve_torbox_alias_matches(cached.clone(), &["abc123".to_string()], |_| {
            async { panic!("no extra request expected") }
        })
        .await;
        assert_eq!(resolved, cached);
    }

    #[tokio::test]
    async fn single_aliased_answer_maps_back_to_requested_hash() {
        let resolved = resolve_torbox_alias_matches(
            BTreeMap::from([(CANONICAL.to_string(), item("aliased.mkv", 2))]),
            &[REQUESTED.to_string()],
            |_| async { panic!("no extra request expected") },
        )
        .await;
        assert_eq!(
            resolved,
            BTreeMap::from([(REQUESTED.to_string(), item("aliased.mkv", 2))])
        );
    }

    #[tokio::test]
    async fn only_missing_hashes_are_asked_again() {
        let asked = Arc::new(StdMutex::new(Vec::<String>::new()));
        let asked_clone = asked.clone();
        let resolved = resolve_torbox_alias_matches(
            BTreeMap::from([
                ("abc123".to_string(), item("exact.mkv", 3)),
                (CANONICAL.to_string(), item("aliased.mkv", 2)),
            ]),
            &["abc123".to_string(), REQUESTED.to_string()],
            move |hash: String| {
                let asked = asked_clone.clone();
                async move {
                    asked.lock().unwrap().push(hash);
                    Some(BTreeMap::from([(
                        CANONICAL.to_string(),
                        item("aliased.mkv", 2),
                    )]))
                }
            },
        )
        .await;
        assert_eq!(*asked.lock().unwrap(), vec![REQUESTED.to_string()]);
        assert_eq!(
            resolved,
            BTreeMap::from([
                ("abc123".to_string(), item("exact.mkv", 3)),
                (CANONICAL.to_string(), item("aliased.mkv", 2)),
                (REQUESTED.to_string(), item("aliased.mkv", 2)),
            ])
        );
    }

    // -- fixtures

    async fn configured_repo(
        provider: &str,
        key: &str,
    ) -> (DebridSettingsRepository, Arc<MemoryStore>, Arc<InMemorySecureStore>) {
        let kv = Arc::new(MemoryStore::new());
        let secure = Arc::new(InMemorySecureStore::default());
        let repo = DebridSettingsRepository::new(kv.clone(), secure.clone(), 1);
        // Key first: set_enabled refuses to enable with no
        // connected resolver yet.
        repo.set_provider_api_key(provider, key).await.unwrap();
        repo.set_enabled(true).await.unwrap();
        repo.set_preferred_resolver_provider_id(provider)
            .await
            .unwrap();
        (repo, kv, secure)
    }

    fn service(
        repo: DebridSettingsRepository,
        mock: Arc<MockHttpClient>,
    ) -> LocalDebridAvailabilityService<Arc<MockHttpClient>> {
        LocalDebridAvailabilityService::new(repo, mock)
    }

    fn torrent_stream(hash: &str) -> StreamItem {
        StreamItem {
            addon_id: "addon:test".to_string(),
            info_hash: Some(hash.to_string()),
            ..Default::default()
        }
    }

    fn group(addon_id: &str, streams: Vec<StreamItem>) -> AddonStreamGroup {
        AddonStreamGroup {
            addon_name: addon_id.to_string(),
            addon_id: addon_id.to_string(),
            streams,
            ..Default::default()
        }
    }

    fn status_of(stream: &StreamItem) -> Option<StreamDebridCacheStatus> {
        stream.debrid_cache_status.clone()
    }

    #[tokio::test]
    async fn no_account_is_total_noop_without_http() {
        let kv = Arc::new(MemoryStore::new());
        let secure = Arc::new(InMemorySecureStore::default());
        let repo = DebridSettingsRepository::new(kv, secure, 1);
        let mock = Arc::new(MockHttpClient::new());
        let svc = service(repo, mock.clone());
        let mut groups = vec![group("addon:test", vec![torrent_stream(HASH_A)])];

        assert_eq!(svc.cache_check_configuration().await, "none");
        assert!(svc.is_cached(HASH_A).await.is_none());
        assert!(!svc.has_pending_cache_check(&groups, None).await);
        svc.mark_checking(&mut groups, None).await;
        svc.annotate_cached_availability(&mut groups, None).await;
        assert!(status_of(&groups[0].streams[0]).is_none());
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn realdebrid_active_has_no_cache_check_capability() {
        // RD configured + preferred: no LocalTorrentCacheCheck,
        // so checks never run (Kotlin `checkCached` has no RD arm
        // and account selection requires the capability).
        let (repo, _kv, _secure) = configured_repo("realdebrid", KEY).await;
        let mock = Arc::new(MockHttpClient::new());
        let svc = service(repo, mock.clone());
        let mut groups = vec![group("addon:test", vec![torrent_stream(HASH_A)])];
        assert_eq!(svc.cache_check_configuration().await, "none");
        svc.annotate_cached_availability(&mut groups, None).await;
        assert!(status_of(&groups[0].streams[0]).is_none());
        assert!(mock.requests().is_empty());
    }

    #[tokio::test]
    async fn torbox_annotate_cached_miss_and_eligibility() {
        let (repo, _kv, _secure) = configured_repo("torbox", KEY).await;
        // Mutations gate stays off (default): checks are
        // read-only and must still run.
        assert!(!repo.allow_account_mutations().await.unwrap());
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/checkcached?format=object",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "success": true,
                    "data": { HASH_A: { "name": "movie.mkv", "size": 123 } }
                }),
            ),
        );
        let svc = service(repo, mock);

        let mut already_cached = torrent_stream(HASH_C);
        already_cached.debrid_cache_status = Some(StreamDebridCacheStatus {
            provider_id: "torbox".to_string(),
            provider_name: "Torbox".to_string(),
            state: StreamDebridCacheState::Cached,
            cached_name: Some("kept.mkv".to_string()),
            cached_size: Some(9),
        });
        let mut groups = vec![
            group(
                "addon:test",
                vec![
                    torrent_stream(&HASH_A.to_uppercase()),
                    torrent_stream(HASH_B),
                    already_cached,
                    StreamItem {
                        addon_id: "addon:test".to_string(),
                        ..Default::default()
                    },
                ],
            ),
            group("addon:other", vec![torrent_stream(HASH_B)]),
        ];
        let eligible: HashSet<String> = ["addon:test".to_string()].into_iter().collect();
        svc.annotate_cached_availability(&mut groups, Some(&eligible))
            .await;

        let streams = &groups[0].streams;
        let a = status_of(&streams[0]).unwrap();
        assert_eq!(a.state, StreamDebridCacheState::Cached);
        assert_eq!(a.provider_id, "torbox");
        assert_eq!(a.provider_name, "Torbox");
        assert_eq!(a.cached_name.as_deref(), Some("movie.mkv"));
        assert_eq!(a.cached_size, Some(123));
        let b = status_of(&streams[1]).unwrap();
        assert_eq!(b.state, StreamDebridCacheState::NotCached);
        assert_eq!(b.cached_name, None);
        // Final state untouched even though HASH_C was not in the
        // batch answer, and the hash-less stream untouched.
        let kept = status_of(&streams[2]).unwrap();
        assert_eq!(kept.state, StreamDebridCacheState::Cached);
        assert_eq!(kept.cached_name.as_deref(), Some("kept.mkv"));
        assert!(status_of(&streams[3]).is_none());
        // Ineligible group untouched.
        assert!(status_of(&groups[1].streams[0]).is_none());
    }

    #[tokio::test]
    async fn torbox_annotate_failure_marks_unknown_even_final() {
        let (repo, _kv, _secure) = configured_repo("torbox", KEY).await;
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/checkcached?format=object",
            CannedResponse::json(500, &serde_json::json!({ "success": false })),
        );
        let svc = service(repo, mock);
        let mut was_cached = torrent_stream(HASH_A);
        was_cached.debrid_cache_status = Some(StreamDebridCacheStatus {
            provider_id: "torbox".to_string(),
            provider_name: "Torbox".to_string(),
            state: StreamDebridCacheState::Cached,
            cached_name: Some("gone.mkv".to_string()),
            cached_size: Some(1),
        });
        let mut groups = vec![group(
            "addon:test",
            vec![was_cached, torrent_stream(HASH_B)],
        )];
        svc.annotate_cached_availability(&mut groups, None).await;
        for stream in &groups[0].streams {
            let status = status_of(stream).unwrap();
            assert_eq!(status.state, StreamDebridCacheState::Unknown);
            assert_eq!(status.cached_name, None);
        }
    }

    #[tokio::test]
    async fn torbox_alias_end_to_end() {
        let (repo, _kv, _secure) = configured_repo("torbox", KEY).await;
        let mock = Arc::new(MockHttpClient::new());
        mock.route_sequence(
            "POST",
            "https://api.torbox.app/v1/api/torrents/checkcached?format=object",
            vec![
                CannedResponse::json(
                    200,
                    &serde_json::json!({
                        "success": true,
                        "data": {
                            HASH_A: { "name": "exact.mkv", "size": 3 },
                            CANONICAL: { "name": "aliased.mkv", "size": 2 }
                        }
                    }),
                ),
                CannedResponse::json(
                    200,
                    &serde_json::json!({
                        "success": true,
                        "data": { CANONICAL: { "name": "aliased.mkv", "size": 2 } }
                    }),
                ),
            ],
        );
        let svc = service(repo, mock.clone());
        let mut groups = vec![group(
            "addon:test",
            vec![torrent_stream(HASH_A), torrent_stream(REQUESTED)],
        )];
        svc.annotate_cached_availability(&mut groups, None).await;
        let streams = &groups[0].streams;
        assert_eq!(
            status_of(&streams[0]).unwrap().cached_name.as_deref(),
            Some("exact.mkv")
        );
        let aliased = status_of(&streams[1]).unwrap();
        assert_eq!(aliased.state, StreamDebridCacheState::Cached);
        assert_eq!(aliased.cached_name.as_deref(), Some("aliased.mkv"));
        assert_eq!(aliased.cached_size, Some(2));
        assert_eq!(mock.requests().len(), 2, "batch + one alias re-fetch");
    }

    #[tokio::test]
    async fn premiumize_annotate_positional() {
        let (repo, _kv, _secure) = configured_repo("premiumize", KEY).await;
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://www.premiumize.me/api/cache/check",
            CannedResponse::json(
                200,
                &serde_json::json!({
                    "status": "success",
                    "response": [true, false],
                    "filename": ["pm.mkv", null],
                    "filesize": ["12345", null]
                }),
            ),
        );
        let svc = service(repo, mock);
        let mut groups = vec![group(
            "addon:test",
            vec![torrent_stream(HASH_A), torrent_stream(HASH_B)],
        )];
        svc.annotate_cached_availability(&mut groups, None).await;
        let a = status_of(&groups[0].streams[0]).unwrap();
        assert_eq!(a.state, StreamDebridCacheState::Cached);
        assert_eq!(a.provider_id, "premiumize");
        assert_eq!(a.cached_name.as_deref(), Some("pm.mkv"));
        assert_eq!(a.cached_size, Some(12345));
        assert_eq!(
            status_of(&groups[0].streams[1]).unwrap().state,
            StreamDebridCacheState::NotCached
        );
    }

    #[tokio::test]
    async fn mark_checking_and_pending_transitions() {
        let (repo, _kv, _secure) = configured_repo("torbox", KEY).await;
        let mock = Arc::new(MockHttpClient::new());
        mock.route(
            "POST",
            "https://api.torbox.app/v1/api/torrents/checkcached?format=object",
            CannedResponse::json(
                200,
                &serde_json::json!({ "success": true, "data": {} }),
            ),
        );
        let svc = service(repo, mock);
        let mut not_cached = torrent_stream(HASH_B);
        not_cached.debrid_cache_status = Some(StreamDebridCacheStatus {
            provider_id: "torbox".to_string(),
            provider_name: "Torbox".to_string(),
            state: StreamDebridCacheState::NotCached,
            cached_name: None,
            cached_size: None,
        });
        let mut cached = torrent_stream(HASH_A);
        cached.debrid_cache_status = Some(StreamDebridCacheStatus {
            provider_id: "torbox".to_string(),
            provider_name: "Torbox".to_string(),
            state: StreamDebridCacheState::Cached,
            cached_name: Some("stay.mkv".to_string()),
            cached_size: Some(4),
        });
        let mut groups = vec![group(
            "addon:test",
            vec![torrent_stream(HASH_C), not_cached, cached],
        )];

        assert!(svc.has_pending_cache_check(&groups, None).await);
        svc.mark_checking(&mut groups, None).await;
        let streams = &groups[0].streams;
        assert_eq!(status_of(&streams[0]).unwrap().state, StreamDebridCacheState::Checking);
        assert_eq!(status_of(&streams[1]).unwrap().state, StreamDebridCacheState::Checking);
        let kept = status_of(&streams[2]).unwrap();
        assert_eq!(kept.state, StreamDebridCacheState::Cached);
        assert_eq!(kept.cached_name.as_deref(), Some("stay.mkv"));
        // CHECKING is not final: still pending until annotated.
        assert!(svc.has_pending_cache_check(&groups, None).await);

        svc.annotate_cached_availability(&mut groups, None).await;
        assert!(!svc.has_pending_cache_check(&groups, None).await);
        assert_eq!(
            status_of(&groups[0].streams[0]).unwrap().state,
            StreamDebridCacheState::NotCached
        );
    }

    #[tokio::test]
    async fn is_cached_tri_state_and_configuration() {
        let (repo, _kv, _secure) = configured_repo("torbox", KEY).await;
        let mock = Arc::new(MockHttpClient::new());
        // Per-hash answers: a static route would let the
        // single-hash alias rule map A's answer onto B.
        mock.route_sequence(
            "POST",
            "https://api.torbox.app/v1/api/torrents/checkcached?format=object",
            vec![
                CannedResponse::json(
                    200,
                    &serde_json::json!({
                        "success": true,
                        "data": { HASH_A: { "name": "movie.mkv", "size": 1 } }
                    }),
                ),
                CannedResponse::json(
                    200,
                    &serde_json::json!({ "success": true, "data": {} }),
                ),
            ],
        );
        let svc = service(repo.clone(), mock.clone());
        assert_eq!(svc.is_cached(&HASH_A.to_uppercase()).await, Some(true));
        assert_eq!(svc.is_cached(HASH_B).await, Some(false));
        let request_count = mock.requests().len();
        assert_eq!(svc.is_cached("   ").await, None);
        assert_eq!(mock.requests().len(), request_count, "blank hash: no HTTP");

        let config = svc.cache_check_configuration().await;
        assert!(config.starts_with("torbox:"), "{config}");
        assert!(!config.contains(KEY), "configuration must not embed the key");

        // Same key in a second repo → same configuration; a
        // different key → different configuration.
        let (repo2, _k2, _s2) = configured_repo("torbox", KEY).await;
        let svc2 = service(repo2, Arc::new(MockHttpClient::new()));
        assert_eq!(svc2.cache_check_configuration().await, config);
        let (repo3, _k3, _s3) = configured_repo("torbox", "SENTINEL-OTHER-KEY").await;
        let svc3 = service(repo3, Arc::new(MockHttpClient::new()));
        assert_ne!(svc3.cache_check_configuration().await, config);
    }
}
