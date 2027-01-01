//! Continue-watching enrichment cache. Ports
//! `features/watchprogress/ContinueWatchingEnrichmentCache.kt`
//! (object + `CachedNextUpItem`/`CachedInProgressItem`/
//! `CachedEnrichmentPayload`) over [`KeyValueStore`], replacing
//! the Kotlin `ContinueWatchingEnrichmentStorage` expect object
//! (Android prefs `nuvio_cw_enrichment`, imported verbatim with
//! the `""` prefix — Phase 4 step 8). Phase 4 design §3.7.
//!
//! Behaviour mirrors Kotlin exactly:
//! - keys are `cw_enrichment_cache_<source.lowercase()>_<pid>`;
//!   the legacy unscoped key `cw_enrichment_cache_<pid>` is
//!   removed on load (cache miss), on save, on invalidate and on
//!   clear-all.
//! - loads are decode-cached per `(profile, source)` scope,
//!   including `None` (absent or malformed), so repeat loads do
//!   no storage work. A malformed payload deletes the key and
//!   treats the scope as empty (Kotlin `loadPayload`): this
//!   cache is regenerable derived data, not user data, so the
//!   §3.3 unreadable-payload gate does not apply (Q8).
//! - saves are generation-guarded (a resolver holding a stale
//!   generation cannot write after invalidation), skip the
//!   write entirely when the payload equals the cached one
//!   (unless `force`), and bump `savedVersion` on real writes.
//! - generation is a plain counter (`AtomicU64`); no clock is
//!   involved, matching Kotlin's `MutableStateFlow<Int>`.
//!
//! Rust divergences: storage reads/writes are async (the
//! `KeyValueStore` trait), so methods are `async` where Kotlin
//! is synchronous; write errors propagate instead of Kotlin's
//! fire-and-forget `apply()`. A failed storage *read* on load
//! yields empty without populating the decode cache, so the
//! next load retries (Kotlin's prefs read cannot fail).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use ruvio_models::WatchProgressSource;
use ruvio_storage::{KeyValueStore, StoreResult};

use crate::progress::build_watch_progress_key;

/// Ports `CachedNextUpItem` field-for-field (including the
/// Kotlin JSON field names and defaults).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedNextUpItem {
    #[serde(rename = "contentId")]
    pub content_id: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default)]
    pub backdrop: Option<String>,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(rename = "videoId")]
    pub video_id: String,
    #[serde(default)]
    pub season: Option<i64>,
    #[serde(default)]
    pub episode: Option<i64>,
    #[serde(rename = "episodeTitle", default)]
    pub episode_title: Option<String>,
    #[serde(rename = "episodeThumbnail", default)]
    pub episode_thumbnail: Option<String>,
    #[serde(rename = "pauseDescription", default)]
    pub pause_description: Option<String>,
    #[serde(default)]
    pub released: Option<String>,
    #[serde(rename = "hasAired", default = "default_true")]
    pub has_aired: bool,
    #[serde(rename = "lastWatched")]
    pub last_watched: i64,
    #[serde(rename = "sortTimestamp")]
    pub sort_timestamp: i64,
    #[serde(rename = "seedSeason", default)]
    pub seed_season: Option<i64>,
    #[serde(rename = "seedEpisode", default)]
    pub seed_episode: Option<i64>,
    #[serde(rename = "isReleaseAlert", default)]
    pub is_release_alert: bool,
    #[serde(rename = "isNewSeasonRelease", default)]
    pub is_new_season_release: bool,
}

/// Ports `CachedInProgressItem` field-for-field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedInProgressItem {
    #[serde(rename = "contentId")]
    pub content_id: String,
    #[serde(rename = "contentType")]
    pub content_type: String,
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default)]
    pub backdrop: Option<String>,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(rename = "videoId")]
    pub video_id: String,
    #[serde(default)]
    pub season: Option<i64>,
    #[serde(default)]
    pub episode: Option<i64>,
    #[serde(rename = "episodeTitle", default)]
    pub episode_title: Option<String>,
    #[serde(rename = "episodeThumbnail", default)]
    pub episode_thumbnail: Option<String>,
    #[serde(rename = "pauseDescription", default)]
    pub pause_description: Option<String>,
    pub position: i64,
    pub duration: i64,
    #[serde(rename = "lastWatched")]
    pub last_watched: i64,
    #[serde(rename = "progressPercent", default)]
    pub progress_percent: Option<f32>,
    #[serde(rename = "progressKey", default)]
    pub progress_key: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Ports `CachedInProgressItem.resolvedProgressKey()`:
/// the stored progress key when non-blank, else the built
/// `contentId[_s<season>e<episode>]` key.
pub fn cached_in_progress_resolved_progress_key(item: &CachedInProgressItem) -> String {
    match &item.progress_key {
        Some(key) if !key.trim().is_empty() => key.clone(),
        _ => build_watch_progress_key(&item.content_id, item.season, item.episode),
    }
}

/// Ports the private `CachedEnrichmentPayload`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CachedEnrichmentPayload {
    #[serde(rename = "nextUp", default)]
    pub next_up: Vec<CachedNextUpItem>,
    #[serde(rename = "inProgress", default)]
    pub in_progress: Vec<CachedInProgressItem>,
}

const STORAGE_KEY: &str = "cw_enrichment_cache";

/// Lowercase enum-name fragment of a source, matching Kotlin
/// `source.name.lowercase()` (`trakt`, `simkl`, `nuvio_sync`,
/// `mdblist`).
fn source_storage_name(source: WatchProgressSource) -> &'static str {
    match source {
        WatchProgressSource::Trakt => "trakt",
        WatchProgressSource::Simkl => "simkl",
        WatchProgressSource::NuvioSync => "nuvio_sync",
        WatchProgressSource::MdbList => "mdblist",
    }
}

/// Ports `continueWatchingEnrichmentStorageKey`:
/// `cw_enrichment_cache_<source>_<pid>`.
pub fn cw_enrichment_storage_key(profile_id: i64, source: WatchProgressSource) -> String {
    format!("{STORAGE_KEY}_{}_{profile_id}", source_storage_name(source))
}

/// Ports `legacyStorageKey`: the pre-source unscoped
/// `cw_enrichment_cache_<pid>`, deleted on load/save.
pub fn legacy_cw_enrichment_storage_key(profile_id: i64) -> String {
    format!("{STORAGE_KEY}_{profile_id}")
}

struct CacheInner {
    /// Decode cache per scope; `None` = known-absent/malformed.
    cached: HashMap<(i64, WatchProgressSource), Option<CachedEnrichmentPayload>>,
}

/// Ports the `ContinueWatchingEnrichmentCache` object. One
/// instance per store (the app holds a single shared instance,
/// like Kotlin's object).
pub struct ContinueWatchingEnrichmentCache {
    store: Arc<dyn KeyValueStore>,
    inner: Mutex<CacheInner>,
    generation: AtomicU64,
    saved_version: AtomicU64,
}

impl ContinueWatchingEnrichmentCache {
    pub fn new(store: Arc<dyn KeyValueStore>) -> Self {
        Self {
            store,
            inner: Mutex::new(CacheInner {
                cached: HashMap::new(),
            }),
            generation: AtomicU64::new(0),
            saved_version: AtomicU64::new(0),
        }
    }

    /// Kotlin `generation` StateFlow value.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Kotlin `savedVersion` StateFlow value (bumped on every
    /// persisted save; equal-payload skips do not bump it).
    pub fn saved_version(&self) -> u64 {
        self.saved_version.load(Ordering::SeqCst)
    }

    pub async fn get_next_up_snapshot(
        &self,
        profile_id: i64,
        source: WatchProgressSource,
    ) -> Vec<CachedNextUpItem> {
        self.load_payload(profile_id, source)
            .await
            .map(|p| p.next_up)
            .unwrap_or_default()
    }

    pub async fn get_in_progress_snapshot(
        &self,
        profile_id: i64,
        source: WatchProgressSource,
    ) -> Vec<CachedInProgressItem> {
        self.load_payload(profile_id, source)
            .await
            .map(|p| p.in_progress)
            .unwrap_or_default()
    }

    pub async fn get_snapshots(
        &self,
        profile_id: i64,
        source: WatchProgressSource,
    ) -> (Vec<CachedNextUpItem>, Vec<CachedInProgressItem>) {
        match self.load_payload(profile_id, source).await {
            Some(payload) => (payload.next_up, payload.in_progress),
            None => (Vec::new(), Vec::new()),
        }
    }

    /// Ports `saveSnapshots`. Returns `false` without writing
    /// when `generation` is stale or encoding fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn save_snapshots(
        &self,
        profile_id: i64,
        source: WatchProgressSource,
        generation: u64,
        next_up: Vec<CachedNextUpItem>,
        in_progress: Vec<CachedInProgressItem>,
        force: bool,
    ) -> StoreResult<bool> {
        let mut inner = self.inner.lock().await;
        if generation != self.generation.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let payload = CachedEnrichmentPayload {
            next_up,
            in_progress,
        };
        let scope = (profile_id, source);
        if !force {
            if let Some(Some(cached)) = inner.cached.get(&scope) {
                if *cached == payload {
                    return Ok(true);
                }
            }
        }
        self.remove_legacy(profile_id).await?;
        let encoded = match serde_json::to_string(&payload) {
            Ok(text) => text,
            Err(_) => return Ok(false),
        };
        self.store
            .put(&cw_enrichment_storage_key(profile_id, source), &encoded)
            .await?;
        inner.cached.insert(scope, Some(payload));
        self.saved_version.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }

    /// Ports `invalidate`: drop one scope everywhere and bump
    /// the generation (rejecting in-flight resolver writes).
    pub async fn invalidate(&self, profile_id: i64, source: WatchProgressSource) -> StoreResult<()> {
        let mut inner = self.inner.lock().await;
        self.store
            .remove(&cw_enrichment_storage_key(profile_id, source))
            .await?;
        self.remove_legacy(profile_id).await?;
        inner.cached.remove(&(profile_id, source));
        self.advance_generation();
        Ok(())
    }

    /// Ports `clearAll`: drop every source scope for a profile.
    pub async fn clear_all(&self, profile_id: i64) -> StoreResult<()> {
        let mut inner = self.inner.lock().await;
        for source in [
            WatchProgressSource::Trakt,
            WatchProgressSource::Simkl,
            WatchProgressSource::NuvioSync,
            WatchProgressSource::MdbList,
        ] {
            self.store
                .remove(&cw_enrichment_storage_key(profile_id, source))
                .await?;
            inner.cached.remove(&(profile_id, source));
        }
        self.remove_legacy(profile_id).await?;
        self.advance_generation();
        Ok(())
    }

    /// Ports `clearLocalState` (account clear): memory only.
    pub async fn clear_local_state(&self) {
        let mut inner = self.inner.lock().await;
        inner.cached.clear();
        self.advance_generation();
    }

    /// Ports `onProfileChanged`: memory only.
    pub async fn on_profile_changed(&self) {
        self.clear_local_state().await
    }

    async fn load_payload(
        &self,
        profile_id: i64,
        source: WatchProgressSource,
    ) -> Option<CachedEnrichmentPayload> {
        let mut inner = self.inner.lock().await;
        let scope = (profile_id, source);
        if let Some(cached) = inner.cached.get(&scope) {
            return cached.clone();
        }
        // Kotlin removes the legacy key on every cache miss,
        // before reading (best-effort here: a removal failure
        // must not hide the scoped payload).
        let _ = self.remove_legacy(profile_id).await;
        let raw = match self
            .store
            .get(&cw_enrichment_storage_key(profile_id, source))
            .await
        {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                inner.cached.insert(scope, None);
                return None;
            }
            Err(_) => return None,
        };
        match serde_json::from_str::<CachedEnrichmentPayload>(&raw) {
            Ok(payload) => {
                inner.cached.insert(scope, Some(payload.clone()));
                Some(payload)
            }
            Err(_) => {
                // Malformed = delete-and-treat-empty (Q8).
                inner.cached.insert(scope, None);
                let _ = self
                    .store
                    .remove(&cw_enrichment_storage_key(profile_id, source))
                    .await;
                None
            }
        }
    }

    async fn remove_legacy(&self, profile_id: i64) -> StoreResult<()> {
        self.store
            .remove(&legacy_cw_enrichment_storage_key(profile_id))
            .await
    }

    fn advance_generation(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_storage::MemoryStore;
    use std::sync::atomic::AtomicUsize;

    /// Counting wrapper mirroring the Kotlin test's
    /// `RecordingPreferences` (read/edit counts).
    struct CountingStore {
        inner: MemoryStore,
        reads: AtomicUsize,
        writes: AtomicUsize,
    }

    impl CountingStore {
        fn new() -> Self {
            Self {
                inner: MemoryStore::new(),
                reads: AtomicUsize::new(0),
                writes: AtomicUsize::new(0),
            }
        }
        fn read_count(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
        fn write_count(&self) -> usize {
            self.writes.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl KeyValueStore for CountingStore {
        async fn get(&self, key: &str) -> StoreResult<Option<String>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.get(key).await
        }
        async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            self.inner.put(key, value).await
        }
        async fn remove(&self, key: &str) -> StoreResult<()> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            self.inner.remove(key).await
        }
        async fn clear(&self) -> StoreResult<()> {
            self.inner.clear().await
        }
        async fn keys(&self) -> StoreResult<Vec<String>> {
            self.inner.keys().await
        }
    }

    fn item(name: &str) -> CachedNextUpItem {
        CachedNextUpItem {
            content_id: "show".to_string(),
            content_type: "series".to_string(),
            name: name.to_string(),
            poster: None,
            backdrop: None,
            logo: None,
            video_id: "show:1:2".to_string(),
            season: None,
            episode: None,
            episode_title: None,
            episode_thumbnail: None,
            pause_description: None,
            released: None,
            has_aired: true,
            last_watched: 1,
            sort_timestamp: 2,
            seed_season: None,
            seed_episode: None,
            is_release_alert: false,
            is_new_season_release: false,
        }
    }

    async fn save_one(
        cache: &ContinueWatchingEnrichmentCache,
        item: CachedNextUpItem,
        profile_id: i64,
        source: WatchProgressSource,
    ) -> bool {
        cache
            .save_snapshots(
                profile_id,
                source,
                cache.generation(),
                vec![item],
                vec![],
                false,
            )
            .await
            .unwrap()
    }

    fn cache_over(store: Arc<CountingStore>) -> ContinueWatchingEnrichmentCache {
        ContinueWatchingEnrichmentCache::new(store)
    }

    /// `ContinueWatchingEnrichmentCacheTest`: key shapes.
    #[test]
    fn storage_keys_are_scoped_by_profile_and_source() {
        assert_eq!(
            cw_enrichment_storage_key(2, WatchProgressSource::Trakt),
            "cw_enrichment_cache_trakt_2"
        );
        assert_eq!(
            cw_enrichment_storage_key(2, WatchProgressSource::NuvioSync),
            "cw_enrichment_cache_nuvio_sync_2"
        );
        assert_eq!(
            legacy_cw_enrichment_storage_key(2),
            "cw_enrichment_cache_2"
        );
    }

    /// `ContinueWatchingEnrichmentCacheTest`: stale generation
    /// cannot write after invalidation.
    #[tokio::test]
    async fn stale_generation_cannot_write_after_invalidation() {
        let cache = cache_over(Arc::new(CountingStore::new()));
        let stale = cache.generation();
        cache.invalidate(4, WatchProgressSource::Trakt).await.unwrap();
        assert!(!cache
            .save_snapshots(4, WatchProgressSource::Trakt, stale, vec![], vec![], false)
            .await
            .unwrap());
        assert!(cache
            .save_snapshots(
                4,
                WatchProgressSource::Trakt,
                cache.generation(),
                vec![],
                vec![],
                false
            )
            .await
            .unwrap());
        cache.clear_all(4).await.unwrap();
    }

    /// `ContinueWatchingEnrichmentCacheTest`: account clear.
    #[tokio::test]
    async fn account_clear_invalidates_previous_writes() {
        let cache = cache_over(Arc::new(CountingStore::new()));
        let stale = cache.generation();
        cache.clear_local_state().await;
        assert!(!cache
            .save_snapshots(1, WatchProgressSource::NuvioSync, stale, vec![], vec![], false)
            .await
            .unwrap());
    }

    /// `ContinueWatchingEnrichmentStorageTest`:
    /// loaded snapshots reuse decoded lists without storage work.
    #[tokio::test]
    async fn loaded_snapshots_reuse_without_storage_work() {
        let store = Arc::new(CountingStore::new());
        let cache = cache_over(store.clone());
        assert!(save_one(&cache, item("cached"), 1, WatchProgressSource::Simkl).await);
        cache.clear_local_state().await;

        let (next_up, in_progress) = cache.get_snapshots(1, WatchProgressSource::Simkl).await;
        let reads = store.read_count();
        let writes = store.write_count();

        let (next_up2, in_progress2) = cache.get_snapshots(1, WatchProgressSource::Simkl).await;
        assert_eq!(next_up2, next_up);
        assert_eq!(in_progress2, in_progress);
        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await,
            next_up
        );
        assert_eq!(
            cache.get_in_progress_snapshot(1, WatchProgressSource::Simkl).await,
            in_progress
        );
        assert_eq!(reads, store.read_count());
        assert_eq!(writes, store.write_count());
        assert_eq!(next_up.single_name(), "cached");
    }

    /// `ContinueWatchingEnrichmentStorageTest`:
    /// absent and malformed snapshots load only once; the
    /// malformed key is removed.
    #[tokio::test]
    async fn absent_and_malformed_load_once_and_malformed_key_removed() {
        let store = Arc::new(CountingStore::new());
        let cache = cache_over(store.clone());
        let malformed_key = cw_enrichment_storage_key(2, WatchProgressSource::Simkl);
        store.put(&malformed_key, "invalid json").await.unwrap();

        assert!(cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.is_empty());
        assert!(cache.get_next_up_snapshot(2, WatchProgressSource::Simkl).await.is_empty());
        let reads = store.read_count();
        let writes = store.write_count();

        assert!(cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.is_empty());
        assert!(cache.get_next_up_snapshot(2, WatchProgressSource::Simkl).await.is_empty());
        assert_eq!(reads, store.read_count());
        assert_eq!(writes, store.write_count());
        assert!(store.get(&malformed_key).await.unwrap().is_none());
    }

    /// `ContinueWatchingEnrichmentStorageTest`: profile/source
    /// separation + profile-change stale rejection.
    #[tokio::test]
    async fn profiles_and_sources_stay_separate() {
        let store = Arc::new(CountingStore::new());
        let cache = cache_over(store.clone());
        assert!(save_one(&cache, item("simkl"), 1, WatchProgressSource::Simkl).await);
        assert!(save_one(&cache, item("trakt"), 1, WatchProgressSource::Trakt).await);
        assert!(save_one(&cache, item("other profile"), 2, WatchProgressSource::Simkl).await);

        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Trakt).await.single_name(),
            "trakt"
        );
        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.single_name(),
            "simkl"
        );
        let stale = cache.generation();
        let reads = store.read_count();
        cache.on_profile_changed().await;

        assert!(!cache
            .save_snapshots(1, WatchProgressSource::Simkl, stale, vec![item("stale")], vec![], false)
            .await
            .unwrap());
        assert_eq!(
            cache.get_next_up_snapshot(2, WatchProgressSource::Simkl).await.single_name(),
            "other profile"
        );
        // Exactly one fresh read after the memory clear (the
        // profile-2 scope miss reloads; profile-1 was already
        // decode-cached... after clear it reloads too).
        assert!(store.read_count() > reads);
        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.single_name(),
            "simkl"
        );
    }

    /// `ContinueWatchingEnrichmentStorageTest`:
    /// invalidate/clearAll remove only their scope.
    #[tokio::test]
    async fn invalidation_removes_only_its_snapshots() {
        let cache = cache_over(Arc::new(CountingStore::new()));
        assert!(save_one(&cache, item("simkl"), 1, WatchProgressSource::Simkl).await);
        assert!(save_one(&cache, item("trakt"), 1, WatchProgressSource::Trakt).await);
        assert!(save_one(&cache, item("other profile"), 2, WatchProgressSource::Simkl).await);
        let stale = cache.generation();

        cache.invalidate(1, WatchProgressSource::Simkl).await.unwrap();
        assert!(!cache
            .save_snapshots(1, WatchProgressSource::Simkl, stale, vec![item("stale")], vec![], false)
            .await
            .unwrap());
        assert!(cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.is_empty());
        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Trakt).await.single_name(),
            "trakt"
        );

        cache.clear_all(1).await.unwrap();
        assert!(cache.get_next_up_snapshot(1, WatchProgressSource::Trakt).await.is_empty());
        assert_eq!(
            cache.get_next_up_snapshot(2, WatchProgressSource::Simkl).await.single_name(),
            "other profile"
        );
    }

    /// `ContinueWatchingEnrichmentStorageTest`: account
    /// clearing drops items and rejects old writes.
    #[tokio::test]
    async fn account_clearing_drops_items_and_rejects_old_writes() {
        let store = Arc::new(CountingStore::new());
        let cache = cache_over(store.clone());
        assert!(save_one(&cache, item("old account"), 1, WatchProgressSource::Simkl).await);
        let stale = cache.generation();

        cache.clear_local_state().await;
        store.clear().await.unwrap();

        assert!(!cache
            .save_snapshots(1, WatchProgressSource::Simkl, stale, vec![item("stale")], vec![], false)
            .await
            .unwrap());
        assert!(cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.is_empty());
        assert!(save_one(&cache, item("new account"), 1, WatchProgressSource::Simkl).await);
        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.single_name(),
            "new account"
        );
    }

    /// `ContinueWatchingEnrichmentStorageTest`: equal snapshots
    /// skip writes; force still persists; savedVersion moves
    /// only on real writes.
    #[tokio::test]
    async fn equal_snapshots_skip_writes_and_force_persists() {
        let store = Arc::new(CountingStore::new());
        let cache = cache_over(store.clone());
        let original = item("cached");
        assert!(save_one(&cache, original.clone(), 1, WatchProgressSource::Simkl).await);
        let writes = store.write_count();
        let version = cache.saved_version();

        assert!(save_one(&cache, original.clone(), 1, WatchProgressSource::Simkl).await);
        assert_eq!(writes, store.write_count());
        assert_eq!(version, cache.saved_version());

        assert!(cache
            .save_snapshots(
                1,
                WatchProgressSource::Simkl,
                cache.generation(),
                vec![original],
                vec![],
                true
            )
            .await
            .unwrap());
        assert!(store.write_count() > writes);
        assert_eq!(version + 1, cache.saved_version());
    }

    /// `ContinueWatchingEnrichmentStorageTest`: different items
    /// with the same hash are persisted (Rust equality is
    /// structural; the Kotlin hash-collision setup collapses
    /// to "different payload writes").
    #[tokio::test]
    async fn different_items_are_persisted() {
        let cache = cache_over(Arc::new(CountingStore::new()));
        assert!(save_one(&cache, item("Aa"), 1, WatchProgressSource::Simkl).await);
        assert!(save_one(&cache, item("BB"), 1, WatchProgressSource::Simkl).await);
        cache.clear_local_state().await;
        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.single_name(),
            "BB"
        );
    }

    /// `ContinueWatchingEnrichmentStorageTest`: saved snapshots
    /// do not retain caller mutations (Rust ownership: the
    /// cache stores its own copy).
    #[tokio::test]
    async fn saved_snapshots_do_not_retain_caller_lists() {
        let cache = cache_over(Arc::new(CountingStore::new()));
        let mut next_up = vec![item("saved")];
        assert!(cache
            .save_snapshots(
                1,
                WatchProgressSource::Simkl,
                cache.generation(),
                next_up.clone(),
                vec![],
                false
            )
            .await
            .unwrap());
        next_up.clear();
        assert_eq!(
            cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await.single_name(),
            "saved"
        );
    }

    /// Legacy unscoped key is removed on load and save.
    #[tokio::test]
    async fn legacy_key_removed_on_load_and_save() {
        let store = Arc::new(CountingStore::new());
        let cache = cache_over(store.clone());
        store
            .put(&legacy_cw_enrichment_storage_key(1), "{}")
            .await
            .unwrap();
        let _ = cache.get_next_up_snapshot(1, WatchProgressSource::Simkl).await;
        assert!(store
            .get(&legacy_cw_enrichment_storage_key(1))
            .await
            .unwrap()
            .is_none());

        store
            .put(&legacy_cw_enrichment_storage_key(1), "{}")
            .await
            .unwrap();
        assert!(save_one(&cache, item("x"), 1, WatchProgressSource::Simkl).await);
        assert!(store
            .get(&legacy_cw_enrichment_storage_key(1))
            .await
            .unwrap()
            .is_none());
    }

    /// Store whose next `put` blocks until released, so a test
    /// can hold a save in flight (cache lock held, inside the
    /// storage write) while `clearAll` runs.
    struct GatedStore {
        inner: MemoryStore,
        gate: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
        entered: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }

    impl GatedStore {
        fn new() -> Self {
            Self {
                inner: MemoryStore::new(),
                gate: std::sync::Mutex::new(None),
                entered: std::sync::Mutex::new(None),
            }
        }

        fn arm(
            &self,
            release: tokio::sync::oneshot::Receiver<()>,
            entered: tokio::sync::oneshot::Sender<()>,
        ) {
            *self.gate.lock().unwrap() = Some(release);
            *self.entered.lock().unwrap() = Some(entered);
        }
    }

    #[async_trait::async_trait]
    impl KeyValueStore for GatedStore {
        async fn get(&self, key: &str) -> StoreResult<Option<String>> {
            self.inner.get(key).await
        }
        async fn put(&self, key: &str, value: &str) -> StoreResult<()> {
            let release = self.gate.lock().unwrap().take();
            if let Some(release) = release {
                let entered = self.entered.lock().unwrap().take();
                if let Some(entered) = entered {
                    let _ = entered.send(());
                }
                let _ = release.await;
            }
            self.inner.put(key, value).await
        }
        async fn remove(&self, key: &str) -> StoreResult<()> {
            self.inner.remove(key).await
        }
        async fn clear(&self) -> StoreResult<()> {
            self.inner.clear().await
        }
        async fn keys(&self) -> StoreResult<Vec<String>> {
            self.inner.keys().await
        }
    }

    /// Post-acceptance check (step 8 review): a save started
    /// before `clearAll` and finishing after it must not leave
    /// stale data behind. The save holds the cache lock inside
    /// its (gated) storage write while `clearAll` is invoked;
    /// `clearAll` serializes behind it, then removes the
    /// just-written payload and bumps the generation — and a
    /// late save carrying the pre-clear generation is rejected
    /// outright, writing nothing.
    #[tokio::test]
    async fn save_in_flight_during_clear_all_leaves_no_stale_data() {
        use std::time::Duration;

        let store = Arc::new(GatedStore::new());
        let cache = Arc::new(ContinueWatchingEnrichmentCache::new(store.clone()));
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        store.arm(release_rx, entered_tx);

        let generation0 = cache.generation();
        let save_handle = {
            let cache = cache.clone();
            tokio::spawn(async move {
                cache
                    .save_snapshots(
                        1,
                        WatchProgressSource::Simkl,
                        generation0,
                        vec![item("stale")],
                        vec![],
                        false,
                    )
                    .await
            })
        };
        // The save is inside its storage write, holding the lock.
        entered_rx.await.unwrap();

        let clear_handle = {
            let cache = cache.clone();
            tokio::spawn(async move { cache.clear_all(1).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            cache.generation(),
            generation0,
            "clearAll must serialize behind the in-flight save"
        );

        release_tx.send(()).unwrap();
        assert!(save_handle.await.unwrap().unwrap());
        clear_handle.await.unwrap().unwrap();

        let key = cw_enrichment_storage_key(1, WatchProgressSource::Simkl);
        assert!(
            store.inner.get(&key).await.unwrap().is_none(),
            "stale payload must not survive clearAll"
        );
        assert!(cache
            .get_next_up_snapshot(1, WatchProgressSource::Simkl)
            .await
            .is_empty());

        // A save carrying the pre-clear generation, finishing
        // after clearAll, is rejected and writes nothing.
        assert!(!cache
            .save_snapshots(
                1,
                WatchProgressSource::Simkl,
                generation0,
                vec![item("stale")],
                vec![],
                false
            )
            .await
            .unwrap());
        assert!(store.inner.get(&key).await.unwrap().is_none());
    }

    trait SingleName {
        fn single_name(&self) -> &str;
    }
    impl SingleName for Vec<CachedNextUpItem> {
        fn single_name(&self) -> &str {
            &self.as_slice()[0].name
        }
    }
}
