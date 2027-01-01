//! `WatchedRepository` local core. Ports the local (non-sync) parts
//! of `features/watched/WatchedRepository.kt`: payload load/persist
//! (codec + 4 Mi-char guard), batch mark/unmark/toggle with one
//! batch timestamp, alias-aware lookups, fully-watched series state
//! and reconciliation. Server refresh/push/delta are sync-phase
//! work; dirty keys, delta cursor fields and provider payloads are
//! maintained/persisted exactly as Kotlin does so that phase can
//! attach without a format change.
//!
//! Approved divergences (docs/phase3-design.md Appendix A):
//! - Q1: the payload key is the importer-produced
//!   `watched_watched_payload_<profileId>` (Kotlin
//!   `watched_payload_<id>` with the `watched_` migration prefix).
//! - Q3: the effective source is always Nuvio Sync. Provider
//!   payloads are loaded and re-persisted untouched; provider
//!   items never leak into lookups.
//! - Unreadable payloads (oversized > 4 Mi chars, or corrupt
//!   JSON): Kotlin discards oversized payloads to empty state and
//!   overwrites the stored value with `""` on load
//!   (`WatchedRepository.kt:115,117-118,234-237`); corrupt JSON
//!   decodes to empty with no write-back (`:238-240`). Ruvio
//!   diverges for data safety: the original stored value is
//!   preserved verbatim, mutating calls return
//!   [`WatchedError::PayloadUnreadable`] and apply nothing while
//!   unreadable, and the sync client refuses watched/progress
//!   pushes by inspecting the persisted payload directly (so the
//!   block holds after a restart, before any repository loads).
//!   Same rule applies to corrupt payloads.
//!
//! Mutation order mirrors Kotlin: update in-memory → publish
//! snapshot → persist payload. Public mutators take the current
//! [`ProfileToken`]; a stale token (profile switched since it was
//! captured) makes the call a no-op error, mirroring Kotlin's
//! profile+generation guards. Capture a token via
//! [`WatchedRepository::token`] after [`WatchedRepository::ensure_loaded`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use ruvio_config::Clock;
use ruvio_models::{
    MetaDetails, MetaVideo, StoredWatchedPayload, WatchedItem, WatchProgressEntry,
    WatchProgressSource,
};
use ruvio_storage::{KeyValueStore, StoreError};

use crate::continue_watching_preferences::{
    clear_dismissed_keys_best_effort, DismissedNextUpClearHook,
};
use crate::release_dates::ReleaseContext;
use crate::watched::{
    is_episodic_type, meta_has_watched_all_main_season_episodes, normalized_marked_at,
    should_restore_watched_payload, to_series_watched_item, watched_item_key, watched_item_keys,
    WatchedTrackerHistorySync,
};

/// Errors returned by the repository's async operations.
#[derive(Debug, thiserror::Error)]
pub enum WatchedError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("stale profile token")]
    StaleToken,
    /// The stored payload is unreadable (oversized/corrupt): the
    /// edit is refused and nothing was applied or persisted, so the
    /// original stored value survives verbatim. Carries the payload
    /// key. (Part A hardening: edits while unreadable return this
    /// error instead of silently applying in memory.)
    #[error("stored payload unreadable, edit refused: {0}")]
    PayloadUnreadable(String),
}

pub type WatchedResult<T> = Result<T, WatchedError>;

/// Profile identity + generation guard (design §3). Bump on reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileToken {
    pub profile_id: i64,
    pub generation: u64,
}

/// Published snapshot (Kotlin `WatchedUiState` + fully-watched keys).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WatchedSnapshot {
    pub items: Vec<WatchedItem>,
    pub watched_keys: BTreeSet<String>,
    pub fully_watched_series_keys: BTreeSet<String>,
    pub is_loaded: bool,
    pub has_loaded_remote_items: bool,
    /// Stored payload could not be read (oversized/corrupt): the
    /// original stored value is preserved, persistence is
    /// suppressed, and sync must not run until it is readable.
    pub payload_unreadable: bool,
}

/// Importer-aligned payload key (Q1-A): Kotlin key
/// `watched_payload_<profileId>` under the `watched_` migration prefix.
pub fn watched_payload_key(profile_id: i64) -> String {
    format!("watched_watched_payload_{profile_id}")
}

struct Inner {
    profile_id: i64,
    generation: u64,
    has_loaded: bool,
    /// Insertion-ordered entries (Kotlin `mutableMapOf` semantics:
    /// re-put keeps position, value replaced). Key = own watched key.
    entries: Vec<(String, WatchedItem)>,
    dirty_keys: BTreeSet<String>,
    fully_watched_series_keys: BTreeSet<String>,
    expanded_sibling_keys: BTreeSet<String>,
    last_successful_push_epoch_ms: i64,
    delta_cursor_event_id: i64,
    delta_initialized: bool,
    /// Provider payloads preserved verbatim (Q3).
    provider_payloads: BTreeMap<String, ruvio_models::StoredProviderWatchedPayload>,
    /// Unknown top-level payload fields, re-emitted verbatim on
    /// persist (forward-compat; mirrors modelling `extra`).
    payload_extra: BTreeMap<String, serde_json::Value>,
    /// Stored payload unreadable (oversized/corrupt) at load.
    payload_unreadable: bool,
    published: WatchedSnapshot,
}

impl Inner {
    fn new(profile_id: i64) -> Self {
        Self {
            profile_id,
            generation: 0,
            has_loaded: false,
            entries: Vec::new(),
            dirty_keys: BTreeSet::new(),
            fully_watched_series_keys: BTreeSet::new(),
            expanded_sibling_keys: BTreeSet::new(),
            last_successful_push_epoch_ms: 0,
            delta_cursor_event_id: 0,
            delta_initialized: false,
            provider_payloads: BTreeMap::new(),
            payload_extra: BTreeMap::new(),
            payload_unreadable: false,
            published: WatchedSnapshot::default(),
        }
    }

    fn reset(&mut self) {
        self.entries.clear();
        self.dirty_keys.clear();
        self.fully_watched_series_keys.clear();
        self.expanded_sibling_keys.clear();
        self.last_successful_push_epoch_ms = 0;
        self.delta_cursor_event_id = 0;
        self.delta_initialized = false;
        self.provider_payloads.clear();
        self.payload_extra.clear();
        self.payload_unreadable = false;
        self.published = WatchedSnapshot::default();
    }

    fn entry_index(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|(k, _)| k == key)
    }

    fn entry_insert(&mut self, key: String, item: WatchedItem) {
        match self.entry_index(&key) {
            Some(pos) => self.entries[pos].1 = item,
            None => self.entries.push((key, item)),
        }
    }
}

fn publish(inner: &mut Inner) {
    let mut items: Vec<WatchedItem> =
        inner.entries.iter().map(|(_, item)| normalized_marked_at(item)).collect();
    // Kotlin `sortedByDescending` is stable; Vec::sort_by is stable too.
    items.sort_by(|a, b| b.marked_at_epoch_ms.cmp(&a.marked_at_epoch_ms));
    let watched_keys: BTreeSet<String> = items
        .iter()
        .map(|item| watched_item_key(&item.media_type, &item.id, item.season, item.episode))
        .collect();
    let mut fully = inner.fully_watched_series_keys.clone();
    fully.extend(inner.expanded_sibling_keys.iter().cloned());
    inner.published = WatchedSnapshot {
        items,
        watched_keys,
        fully_watched_series_keys: fully,
        is_loaded: inner.has_loaded,
        // Remote readiness flips only in the sync phase (refresh).
        has_loaded_remote_items: false,
        payload_unreadable: inner.payload_unreadable,
    };
}

fn build_payload(inner: &Inner) -> StoredWatchedPayload {
    let mut items: Vec<WatchedItem> =
        inner.entries.iter().map(|(_, item)| normalized_marked_at(item)).collect();
    items.sort_by(|a, b| b.marked_at_epoch_ms.cmp(&a.marked_at_epoch_ms));
    StoredWatchedPayload {
        items,
        fully_watched_series_keys: inner.fully_watched_series_keys.clone(),
        expanded_sibling_keys: inner.expanded_sibling_keys.clone(),
        last_successful_push_epoch_ms: inner.last_successful_push_epoch_ms,
        delta_cursor_event_id: inner.delta_cursor_event_id,
        delta_initialized: inner.delta_initialized,
        dirty_watched_keys: inner.dirty_keys.clone(),
        provider_payloads: inner.provider_payloads.clone(),
        extra: inner.payload_extra.clone(),
    }
}

/// Local-core watched repository (see module doc).
pub struct WatchedRepository {
    store: Arc<dyn KeyValueStore>,
    clock: Arc<dyn Clock>,
    state: RwLock<Inner>,
    persist_lock: tokio::sync::Mutex<()>,
    /// Dismissed continue-watching key clearing for the public
    /// mark path (Kotlin `WatchedRepository.kt:777-779`); wired in
    /// step 4 with the CW preferences repository.
    dismissed_clear_hook: Option<Arc<dyn DismissedNextUpClearHook>>,
}

impl WatchedRepository {
    pub fn new(store: Arc<dyn KeyValueStore>, clock: Arc<dyn Clock>, profile_id: i64) -> Self {
        Self {
            store,
            clock,
            state: RwLock::new(Inner::new(profile_id)),
            persist_lock: tokio::sync::Mutex::new(()),
            dismissed_clear_hook: None,
        }
    }

    /// Attach the dismissed-ContinueWatching-clear hook invoked by
    /// the public mark path (step 4).
    pub fn with_dismissed_clear_hook(
        mut self,
        hook: Arc<dyn DismissedNextUpClearHook>,
    ) -> Self {
        self.dismissed_clear_hook = Some(hook);
        self
    }

    pub fn profile_id(&self) -> i64 {
        self.state.read().unwrap().profile_id
    }

    /// Current guard token; capture after `ensure_loaded`.
    pub fn token(&self) -> ProfileToken {
        let inner = self.state.read().unwrap();
        ProfileToken {
            profile_id: inner.profile_id,
            generation: inner.generation,
        }
    }

    /// Always Nuvio Sync (Phase 3 Q3-A): provider credentials may
    /// exist in the store, the effective source never leaves Nuvio.
    pub fn active_source(&self) -> WatchProgressSource {
        WatchProgressSource::NuvioSync
    }

    pub fn is_loaded(&self) -> bool {
        self.state.read().unwrap().has_loaded
    }

    /// Current published snapshot (post-load). Before load: empty.
    /// Whether the stored payload could not be read (oversized or
    /// corrupt) at load: original value preserved, persistence
    /// suppressed, sync blocked. Clears when a reload finds a
    /// readable payload.
    pub fn payload_unreadable(&self) -> bool {
        self.state.read().unwrap().payload_unreadable
    }

    pub fn snapshot(&self) -> WatchedSnapshot {
        self.state.read().unwrap().published.clone()
    }

    pub fn dirty_keys(&self) -> BTreeSet<String> {
        self.state.read().unwrap().dirty_keys.clone()
    }

    /// Base fully-watched keys without sibling expansion
    /// (Kotlin `baseFullyWatchedSeriesKeys`).
    pub fn base_fully_watched_series_keys(&self) -> BTreeSet<String> {
        self.state.read().unwrap().fully_watched_series_keys.clone()
    }

    pub fn expanded_sibling_keys(&self) -> BTreeSet<String> {
        self.state.read().unwrap().expanded_sibling_keys.clone()
    }

    /// Alias-aware lookup (Kotlin `isWatched`): any alias key present.
    pub fn is_watched(
        &self,
        id: &str,
        media_type: &str,
        season: Option<i64>,
        episode: Option<i64>,
    ) -> bool {
        let inner = self.state.read().unwrap();
        if !inner.has_loaded {
            return false;
        }
        watched_item_keys(media_type, id, season, episode)
            .iter()
            .any(|key| inner.entry_index(key).is_some())
    }

    /// Alias-aware fully-watched lookup over the published
    /// (base + expanded sibling) key set.
    pub fn is_fully_watched_series(&self, id: &str, media_type: &str) -> bool {
        let inner = self.state.read().unwrap();
        watched_item_keys(media_type, id, None, None)
            .iter()
            .any(|key| inner.published.fully_watched_series_keys.contains(key))
    }

    /// Load the current profile's payload once (idempotent).
    pub async fn ensure_loaded(&self) -> WatchedResult<()> {
        let profile_id = {
            let inner = self.state.read().unwrap();
            if inner.has_loaded {
                return Ok(());
            }
            inner.profile_id
        };
        self.load_from_disk(profile_id).await
    }

    /// Switch profiles: reloads that profile's payload (drops all
    /// in-memory state first, generation bumped).
    pub async fn on_profile_changed(&self, profile_id: i64) -> WatchedResult<ProfileToken> {
        {
            let inner = self.state.read().unwrap();
            if inner.profile_id == profile_id && inner.has_loaded {
                return Ok(ProfileToken {
                    profile_id: inner.profile_id,
                    generation: inner.generation,
                });
            }
        }
        self.load_from_disk(profile_id).await?;
        Ok(self.token())
    }

    /// Drop in-memory state without touching disk (account wipe
    /// support; Kotlin `clearLocalState`).
    pub fn clear_local_state(&self) {
        let mut inner = self.state.write().unwrap();
        inner.reset();
        inner.has_loaded = false;
        inner.generation += 1;
    }

    async fn load_from_disk(&self, profile_id: i64) -> WatchedResult<()> {
        let key = watched_payload_key(profile_id);
        let mut payload_unreadable = false;
        let stored: Option<StoredWatchedPayload> = match self.store.get(&key).await? {
            None => None,
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    None
                } else if !should_restore_watched_payload(trimmed.chars().count()) {
                    // Kotlin `WatchedRepository.kt:234-237` discards the
                    // payload and overwrites the stored value with `""`
                    // (`shouldRestoreWatchedPayload`, `:115,117-118`).
                    // Ruvio preserves the original value: state loads
                    // empty, the stored bytes stay untouched, edits are
                    // not persisted over them, and sync is blocked
                    // while unreadable (module-doc divergence).
                    tracing::warn!(
                        chars = trimmed.chars().count(),
                        "oversized watched payload; starting empty, stored value preserved, sync blocked"
                    );
                    payload_unreadable = true;
                    None
                } else {
                    match serde_json::from_str::<StoredWatchedPayload>(trimmed) {
                        Ok(payload) => Some(payload),
                        Err(error) => {
                            // Kotlin `:238-240`: corrupt JSON decodes to
                            // empty with no write-back. Same preserve +
                            // block rule as oversized applies here.
                            tracing::warn!(error = %error, "corrupt watched payload; starting empty, stored value preserved, sync blocked");
                            payload_unreadable = true;
                            None
                        }
                    }
                }
            }
        };

        let mut inner = self.state.write().unwrap();
        inner.profile_id = profile_id;
        inner.generation += 1;
        inner.reset();
        inner.payload_unreadable = payload_unreadable;
        inner.has_loaded = true;
        if let Some(payload) = stored {
            inner.last_successful_push_epoch_ms = payload.last_successful_push_epoch_ms;
            inner.delta_cursor_event_id = payload.delta_cursor_event_id;
            inner.delta_initialized = payload.delta_initialized;
            for item in &payload.items {
                let item = normalized_marked_at(item);
                let key = watched_item_key(&item.media_type, &item.id, item.season, item.episode);
                inner.entry_insert(key, item);
            }
            let restored_keys: BTreeSet<String> =
                inner.entries.iter().map(|(k, _)| k.clone()).collect();
            inner.dirty_keys = payload
                .dirty_watched_keys
                .iter()
                .filter(|k| restored_keys.contains(*k))
                .cloned()
                .collect();
            inner.fully_watched_series_keys = payload.fully_watched_series_keys.clone();
            inner.expanded_sibling_keys = payload.expanded_sibling_keys.clone();
            inner.provider_payloads = payload.provider_payloads.clone();
            inner.payload_extra = payload.extra.clone();
        }
        publish(&mut inner);
        Ok(())
    }

    /// Refuse edits while the stored payload is unreadable
    /// (Part A): mutating calls surface
    /// [`WatchedError::PayloadUnreadable`] and apply nothing, so an
    /// edit never appears to succeed over preserved bytes.
    fn ensure_writable(&self) -> WatchedResult<()> {
        let inner = self.state.read().unwrap();
        if inner.payload_unreadable {
            return Err(WatchedError::PayloadUnreadable(watched_payload_key(
                inner.profile_id,
            )));
        }
        Ok(())
    }

    async fn persist(&self) -> WatchedResult<()> {
        let _guard = self.persist_lock.lock().await;
        {
            let inner = self.state.read().unwrap();
            if inner.payload_unreadable {
                // Backstop: never overwrite an unreadable stored
                // payload with in-memory state. Mutators guard at
                // entry (`ensure_writable`); this keeps any other
                // persist path honest too.
                return Err(WatchedError::PayloadUnreadable(watched_payload_key(
                    inner.profile_id,
                )));
            }
        }
        let (key, text) = {
            let inner = self.state.read().unwrap();
            let payload = build_payload(&inner);
            (
                watched_payload_key(inner.profile_id),
                serde_json::to_string(&payload).map_err(StoreError::Serde)?,
            )
        };
        self.store.put(&key, &text).await?;
        Ok(())
    }

    async fn check_token(&self, token: &ProfileToken) -> WatchedResult<()> {
        self.ensure_loaded().await?;
        let inner = self.state.read().unwrap();
        if token.profile_id != inner.profile_id || token.generation != inner.generation {
            return Err(WatchedError::StaleToken);
        }
        Ok(())
    }

    async fn mark_internal(
        &self,
        token: &ProfileToken,
        items: &[WatchedItem],
        _tracker_history_sync: WatchedTrackerHistorySync,
        _sync_remote: bool,
    ) -> WatchedResult<()> {
        self.check_token(token).await?;
        if items.is_empty() {
            return Ok(());
        }
        self.ensure_writable()?;
        // One batch timestamp for the whole mark (Kotlin overwrites
        // whatever the caller passed). Push/mirror deferred to the
        // sync phase; dirty keys are maintained now. (The public
        // mark path additionally clears dismissed
        // continue-watching keys — see `mark_watched`.)
        let marked_at = self.clock.now_epoch_ms();
        {
            let mut inner = self.state.write().unwrap();
            for item in items {
                let mut stamped = item.clone();
                stamped.marked_at_epoch_ms = marked_at;
                let key = watched_item_key(
                    &stamped.media_type,
                    &stamped.id,
                    stamped.season,
                    stamped.episode,
                );
                inner.entry_insert(key.clone(), stamped);
                inner.dirty_keys.insert(key);
            }
            publish(&mut inner);
        }
        self.persist().await
    }

    /// Public mark (Kotlin `markWatched(items)`, Mirror semantics).
    /// Before marking, clears dismissed continue-watching keys for
    /// each distinct episode content (`WatchedRepository.kt:777-779`)
    /// via the step-4 hook; the completion/local-only internal paths
    /// do not clear (mirrors Kotlin's public/internal split).
    pub async fn mark_watched(
        &self,
        token: &ProfileToken,
        items: &[WatchedItem],
    ) -> WatchedResult<()> {
        self.check_token(token).await?;
        if items.is_empty() {
            return Ok(());
        }
        self.ensure_writable()?;
        if let Some(hook) = &self.dismissed_clear_hook {
            let mut content_ids: Vec<String> = Vec::new();
            for item in items.iter().filter(|i| i.is_episode()) {
                if !content_ids.contains(&item.id) {
                    content_ids.push(item.id.clone());
                }
            }
            clear_dismissed_keys_best_effort(hook, &content_ids).await;
        }
        self.mark_internal(token, items, WatchedTrackerHistorySync::Mirror, true)
            .await
    }

    /// Playback-completion mark (Kotlin
    /// `markWatchedFromPlaybackCompletion`): tracker mirroring skipped.
    pub async fn mark_watched_from_playback_completion(
        &self,
        token: &ProfileToken,
        item: &WatchedItem,
        sync_remote: bool,
    ) -> WatchedResult<()> {
        self.mark_internal(
            token,
            std::slice::from_ref(item),
            WatchedTrackerHistorySync::Skip,
            sync_remote,
        )
        .await
    }

    /// Local-only mark (Kotlin `markWatchedLocally`).
    pub async fn mark_watched_locally(
        &self,
        token: &ProfileToken,
        items: &[WatchedItem],
    ) -> WatchedResult<()> {
        self.mark_internal(token, items, WatchedTrackerHistorySync::Skip, false)
            .await
    }

    async fn unmark_internal(
        &self,
        token: &ProfileToken,
        items: &[WatchedItem],
        _sync_remote: bool,
    ) -> WatchedResult<()> {
        self.check_token(token).await?;
        if items.is_empty() {
            return Ok(());
        }
        self.ensure_writable()?;
        let mut removed_any = false;
        {
            let mut inner = self.state.write().unwrap();
            for item in items {
                let keys = watched_item_keys(
                    &item.media_type,
                    &item.id,
                    item.season,
                    item.episode,
                );
                // First alias key present wins (Kotlin unmark).
                if let Some(key) = keys.iter().find(|k| inner.entry_index(k).is_some()) {
                    let pos = inner.entry_index(key).expect("just checked");
                    inner.entries.remove(pos);
                    inner.dirty_keys.remove(key);
                    removed_any = true;
                }
            }
            if removed_any {
                publish(&mut inner);
            }
        }
        if removed_any {
            self.persist().await?;
        }
        Ok(())
    }

    /// Public unmark (Kotlin `unmarkWatched(items)`).
    pub async fn unmark_watched(
        &self,
        token: &ProfileToken,
        items: &[WatchedItem],
    ) -> WatchedResult<()> {
        self.unmark_internal(token, items, true).await
    }

    /// Unmark by identity (Kotlin `unmarkWatched(id, type, ...)`).
    pub async fn unmark_watched_by_id(
        &self,
        token: &ProfileToken,
        id: &str,
        media_type: &str,
        season: Option<i64>,
        episode: Option<i64>,
    ) -> WatchedResult<()> {
        let item = WatchedItem {
            id: id.to_string(),
            media_type: media_type.to_string(),
            name: String::new(),
            season,
            episode,
            ..Default::default()
        };
        self.unmark_internal(token, std::slice::from_ref(&item), true)
            .await
    }

    /// Local-only unmark (Kotlin `unmarkWatchedLocally`).
    pub async fn unmark_watched_locally(
        &self,
        token: &ProfileToken,
        items: &[WatchedItem],
    ) -> WatchedResult<()> {
        self.unmark_internal(token, items, false).await
    }

    /// Toggle one item (Kotlin `toggleWatched`).
    pub async fn toggle_watched(
        &self,
        token: &ProfileToken,
        item: &WatchedItem,
    ) -> WatchedResult<()> {
        self.ensure_loaded().await?;
        if self.is_watched(&item.id, &item.media_type, item.season, item.episode) {
            self.unmark_watched(token, std::slice::from_ref(item)).await
        } else {
            self.mark_watched(token, std::slice::from_ref(item)).await
        }
    }

    /// Update fully-watched flags by key (Kotlin
    /// `updateFullyWatchedSeriesStates`).
    pub async fn update_fully_watched_series_states(
        &self,
        token: &ProfileToken,
        states: &BTreeMap<String, bool>,
    ) -> WatchedResult<()> {
        if states.is_empty() {
            return Ok(());
        }
        self.check_token(token).await?;
        self.ensure_writable()?;
        let mut changed = false;
        {
            let mut inner = self.state.write().unwrap();
            let mut updated = inner.fully_watched_series_keys.clone();
            for (key, flag) in states {
                if *flag {
                    updated.insert(key.clone());
                } else {
                    updated.remove(key);
                }
            }
            if updated != inner.fully_watched_series_keys {
                inner.fully_watched_series_keys = updated;
                changed = true;
                publish(&mut inner);
            }
        }
        if changed {
            self.persist().await?;
        }
        Ok(())
    }

    /// Single-series fully-watched flag (Kotlin
    /// `updateFullyWatchedSeries`; episodic types only).
    pub async fn update_fully_watched_series(
        &self,
        token: &ProfileToken,
        id: &str,
        media_type: &str,
        is_fully_watched: bool,
    ) -> WatchedResult<()> {
        if !is_episodic_type(Some(media_type)) {
            return Ok(());
        }
        let key = watched_item_key(media_type, id, None, None);
        self.update_fully_watched_series_states(token, &BTreeMap::from([(key, is_fully_watched)]))
            .await
    }

    /// Replace expanded sibling keys (Kotlin
    /// `setExpandedFullyWatchedSeriesKeys`).
    pub async fn set_expanded_fully_watched_series_keys(
        &self,
        token: &ProfileToken,
        keys: &BTreeSet<String>,
    ) -> WatchedResult<()> {
        self.check_token(token).await?;
        self.ensure_writable()?;
        let mut changed = false;
        {
            let mut inner = self.state.write().unwrap();
            if inner.expanded_sibling_keys != *keys {
                inner.expanded_sibling_keys = keys.clone();
                changed = true;
                publish(&mut inner);
            }
        }
        if changed {
            self.persist().await?;
        }
        Ok(())
    }

    /// Pure fully-watched computation (Kotlin
    /// `calculateFullyWatchedSeriesState`): every released
    /// main-season episode watched or completed; specials and
    /// unavailable episodes never count.
    pub fn calculate_fully_watched_series_state(
        meta: &MetaDetails,
        ctx: &ReleaseContext<'_>,
        is_episode_watched: &dyn Fn(&MetaVideo) -> bool,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> bool {
        if !is_episodic_type(Some(&meta.media_type)) {
            return false;
        }
        meta_has_watched_all_main_season_episodes(meta, ctx, &|episode| {
            is_episode_watched(episode) || is_episode_completed(episode)
        })
    }

    /// Compute + store the fully-watched flag for one series
    /// (Kotlin `reconcileFullyWatchedSeriesState` with the default
    /// watched predicate over the published snapshot; the Kotlin
    /// Simkl anime fallback is provider-specific and omitted
    /// under Q3). Returns the computed state.
    pub async fn reconcile_fully_watched_series_state(
        &self,
        token: &ProfileToken,
        meta: &MetaDetails,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<bool> {
        if !is_episodic_type(Some(&meta.media_type)) {
            return Ok(false);
        }
        self.ensure_loaded().await?;
        let snapshot = self.snapshot();
        let should = Self::calculate_fully_watched_series_state(
            meta,
            ctx,
            &|episode| {
                snapshot.watched_keys.contains(&watched_item_key(
                    &meta.media_type,
                    &meta.id,
                    episode.season,
                    episode.episode,
                ))
            },
            is_episode_completed,
        );
        let key = watched_item_key(&meta.media_type, &meta.id, None, None);
        self.update_fully_watched_series_states(token, &BTreeMap::from([(key, should)]))
            .await?;
        Ok(should)
    }

    /// Full series reconciliation (Kotlin
    /// `reconcileSeriesWatchedState`): updates the fully-watched
    /// flag, then aligns the series-level watched marker with it.
    pub async fn reconcile_series_watched_state(
        &self,
        token: &ProfileToken,
        meta: &MetaDetails,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<bool> {
        if !is_episodic_type(Some(&meta.media_type)) {
            return Ok(false);
        }
        let should_mark = self
            .reconcile_fully_watched_series_state(token, meta, ctx, is_episode_completed)
            .await?;
        let has_marker = self.is_watched(&meta.id, &meta.media_type, None, None);
        if should_mark && !has_marker {
            let item = to_series_watched_item(meta, 0);
            self.mark_watched(token, std::slice::from_ref(&item)).await?;
        } else if !should_mark && has_marker {
            let item = to_series_watched_item(meta, 0);
            self.unmark_watched(token, std::slice::from_ref(&item)).await?;
        }
        Ok(should_mark)
    }
}

/// Playback-completion watched item from a progress entry (Kotlin
/// `WatchingActions.onProgressEntryUpdated` item construction;
/// the batch timestamp is stamped by the repository core).
pub fn watched_item_from_progress_entry(entry: &WatchProgressEntry) -> WatchedItem {
    WatchedItem {
        id: entry.parent_meta_id.clone(),
        media_type: entry.parent_meta_type.clone(),
        name: entry.title.clone(),
        poster: entry.poster.clone(),
        season: entry.season_number,
        episode: entry.episode_number,
        marked_at_epoch_ms: entry.last_updated_epoch_ms,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watched::{watched_item_key, WatchedTrackerHistorySync};
    use ruvio_config::ManualClock;
    use ruvio_models::{MetaVideo, StoredWatchedPayload};
    use ruvio_storage::MemoryStore;

    const NOW: i64 = 1_704_840_000_000; // 2024-01-10T00:00:00Z

    fn witem(
        id: &str,
        media_type: &str,
        season: Option<i64>,
        episode: Option<i64>,
        marked_at_epoch_ms: i64,
    ) -> WatchedItem {
        WatchedItem {
            id: id.to_string(),
            media_type: media_type.to_string(),
            name: id.to_string(),
            season,
            episode,
            marked_at_epoch_ms,
            ..Default::default()
        }
    }

    fn sut(
        clock_ms: i64,
    ) -> (WatchedRepository, Arc<MemoryStore>, Arc<ManualClock>) {
        let store = Arc::new(MemoryStore::new());
        let clock = Arc::new(ManualClock::at_epoch_ms(clock_ms));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let repo = WatchedRepository::new(store.clone(), clock_dyn, 1);
        (repo, store, clock)
    }

    async fn loaded_token(repo: &WatchedRepository) -> ProfileToken {
        repo.ensure_loaded().await.expect("load");
        repo.token()
    }

    fn ctx() -> ReleaseContext<'static> {
        ReleaseContext::utc("2024-01-10", NOW)
    }

    fn video(id: &str, season: Option<i64>, episode: Option<i64>, released: Option<&str>) -> MetaVideo {
        MetaVideo {
            id: id.to_string(),
            title: Some(id.to_string()),
            season,
            episode,
            released: released.map(|s| s.to_string()),
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors WatchedRepository.kt:757,772,813.
    #[tokio::test]
    async fn watched_mark_unmark_toggle_and_batch_timestamp() {
        let (repo, _store, clock) = sut(5_000);
        let token = loaded_token(&repo).await;
        let a = witem("tt1", "movie", None, None, 111);
        let b = witem("tt2", "movie", None, None, 222);
        repo.mark_watched(&token, &[a.clone(), b.clone()]).await.expect("mark");

        // One batch timestamp overwrites caller timestamps.
        let items = repo.snapshot().items;
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| i.marked_at_epoch_ms == 5_000));
        assert!(repo.dirty_keys().contains(&watched_item_key("movie", "tt1", None, None)));
        assert!(repo.dirty_keys().contains(&watched_item_key("movie", "tt2", None, None)));

        // Re-marking updates the timestamp (and re-dirties).
        clock.set_epoch_ms(6_000);
        repo.mark_watched(&token, std::slice::from_ref(&a)).await.expect("remark");
        let a_now = repo.snapshot().items.into_iter().find(|i| i.id == "tt1").expect("a");
        assert_eq!(a_now.marked_at_epoch_ms, 6_000);

        // Toggle dispatches to unmark when watched.
        repo.toggle_watched(&token, &b).await.expect("toggle off");
        assert!(!repo.is_watched("tt2", "movie", None, None));
        assert!(repo.is_watched("tt1", "movie", None, None));

        // Toggle back on, then unmark by id.
        repo.toggle_watched(&token, &b).await.expect("toggle on");
        assert!(repo.is_watched("tt2", "movie", None, None));
        repo.unmark_watched_by_id(&token, "tt2", "movie", None, None).await.expect("unmark");
        assert!(!repo.is_watched("tt2", "movie", None, None));
        assert!(!repo.dirty_keys().contains(&watched_item_key("movie", "tt2", None, None)));

        // Empty batch is a no-op.
        repo.mark_watched(&token, &[]).await.expect("empty");
    }

    // NOT execution-compared — mirrors WatchedRepository.kt:897,910-916;
    // WatchedModels.kt:97,103.
    #[tokio::test]
    async fn watched_unmark_first_alias_match() {
        let (repo, _store, _clock) = sut(5_000);
        let token = loaded_token(&repo).await;
        repo.mark_watched(&token, &[witem("tt1", "movie", None, None, 0)]).await.expect("mark");
        // Unmark via the `film` alias spelling removes the stored
        // `movie` row (first alias key present).
        repo.unmark_watched_by_id(&token, "tt1", "film", None, None).await.expect("unmark film");
        assert!(!repo.is_watched("tt1", "movie", None, None));
        assert!(!repo.is_watched("tt1", "film", None, None));

        // Series aliases: stored `series`, unmarked via `anime`.
        repo.mark_watched(&token, &[witem("tt9", "series", Some(1), Some(1), 0)])
            .await
            .expect("mark ep");
        repo.unmark_watched_by_id(&token, "tt9", "anime", Some(1), Some(1))
            .await
            .expect("unmark anime");
        assert!(!repo.is_watched("tt9", "series", Some(1), Some(1)));

        // Unmarking an absent item is a silent no-op.
        repo.unmark_watched_by_id(&token, "nope", "movie", None, None).await.expect("noop");
    }

    // NOT execution-compared — mirrors WatchedRepository.kt:1035;
    // WatchedRepositoryTest.kt:87 (`fullyWatchedSeries_ignores_specials`,
    // `..._ignores_explicitly_unavailable_main_episodes`).
    #[tokio::test]
    async fn watched_fully_series_ignores_specials_unavailable() {
        use crate::watched::meta_has_watched_all_main_season_episodes;
        let meta = MetaDetails {
            id: "show".to_string(),
            media_type: "series".to_string(),
            name: "Show".to_string(),
            videos: vec![
                video("special", Some(0), Some(1), Some("2024-01-01")),
                video("ep1", Some(1), Some(1), Some("2024-01-01")),
                video("ep2", Some(1), Some(2), Some("2024-01-01")),
            ],
            ..Default::default()
        };
        assert!(meta_has_watched_all_main_season_episodes(&meta, &ctx(), &|ep| ep.season == Some(1)));

        let meta2 = MetaDetails {
            id: "show".to_string(),
            media_type: "series".to_string(),
            name: "Show".to_string(),
            videos: vec![
                video("s1e1", Some(1), Some(1), Some("2024-01-01")),
                MetaVideo {
                    id: "s3e1".to_string(),
                    title: Some("Episode 1".to_string()),
                    season: Some(3),
                    episode: Some(1),
                    released: None,
                    available: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(meta_has_watched_all_main_season_episodes(&meta2, &ctx(), &|ep| ep.id == "s1e1"));

        // Repository reconcile: mark both main episodes, reconcile
        // sets the marker + fully-watched key; unmarking one clears both.
        let (repo, _store, _clock) = sut(NOW);
        let token = loaded_token(&repo).await;
        let e1 = video("ep1", Some(1), Some(1), Some("2024-01-01"));
        let e2 = video("ep2", Some(1), Some(2), Some("2024-01-01"));
        let future = video("ep3", Some(1), Some(3), Some("2024-03-01"));
        let meta3 = MetaDetails {
            id: "tt-show".to_string(),
            media_type: "series".to_string(),
            name: "Show".to_string(),
            videos: vec![e1.clone(), e2.clone(), future],
            ..Default::default()
        };
        let watched_pred = |ep: &MetaVideo| {
            repo.is_watched("tt-show", "series", ep.season, ep.episode)
        };
        assert!(!WatchedRepository::calculate_fully_watched_series_state(
            &meta3, &ctx(), &watched_pred, &|_| false
        ));
        repo.mark_watched(&token, &[
            crate::watched::to_episode_watched_item(&meta3, &e1, 0),
            crate::watched::to_episode_watched_item(&meta3, &e2, 0),
        ])
        .await
        .expect("mark eps");
        let should = repo
            .reconcile_series_watched_state(&token, &meta3, &ctx(), &|_| false)
            .await
            .expect("reconcile");
        assert!(should);
        assert!(repo.is_fully_watched_series("tt-show", "series"));
        assert!(repo.is_watched("tt-show", "series", None, None));

        repo.unmark_watched_by_id(&token, "tt-show", "series", e2.season, e2.episode)
            .await
            .expect("unmark e2");
        let should = repo
            .reconcile_series_watched_state(&token, &meta3, &ctx(), &|_| false)
            .await
            .expect("reconcile 2");
        assert!(!should);
        assert!(!repo.is_fully_watched_series("tt-show", "series"));
        assert!(!repo.is_watched("tt-show", "series", None, None));
    }

    // Oversized payload: empty in-memory state, original stored
    // value preserved, sync blocked (Ruvio divergence from Kotlin
    // `WatchedRepository.kt:234-237`, which overwrites with "").
    #[tokio::test]
    async fn watched_oversized_payload_preserved_and_sync_blocked() {
        // Kotlin `WatchedRepository.kt:115,117-118,234-237` discards
        // oversized payloads to empty state AND overwrites the stored
        // value with "" on load. Ruvio diverges (module doc): the
        // original stored value must survive later loads and edits,
        // and sync is blocked while it cannot be read.
        let (repo, store, _clock) = sut(5_000);
        let key = watched_payload_key(1);
        let oversized = "x".repeat(crate::watched::MAX_RESTORABLE_WATCHED_PAYLOAD_CHARS + 1);
        store.put(&key, &oversized).await.expect("seed");

        repo.ensure_loaded().await.expect("load");
        assert!(repo.is_loaded());
        assert!(repo.snapshot().items.is_empty(), "discarded to empty state");
        assert!(repo.payload_unreadable(), "sync blocked while unreadable");
        assert!(repo.snapshot().payload_unreadable);
        // Not overwritten by the load itself.
        assert_eq!(store.get(&key).await.expect("read"), Some(oversized.clone()));

        // A fresh repository over the same store (later load) also
        // preserves it.
        let repo2 = WatchedRepository::new(store.clone(), Arc::new(ruvio_config::ManualClock::at_epoch_ms(5_000)), 1);
        repo2.ensure_loaded().await.expect("reload");
        assert_eq!(store.get(&key).await.expect("read"), Some(oversized.clone()));

        // While unreadable, edits return an error and apply
        // nothing (Part A); the original stored value is untouched.
        let token = repo.token();
        let err = repo
            .mark_watched(&token, &[witem("tt1", "movie", None, None, 0)])
            .await
            .expect_err("edit while unreadable must error");
        assert!(
            matches!(err, WatchedError::PayloadUnreadable(_)),
            "{err:?}"
        );
        assert!(!repo.is_watched("tt1", "movie", None, None), "no edit applied");
        assert!(repo
            .unmark_watched_by_id(&token, "tt1", "movie", None, None)
            .await
            .is_err());
        assert!(repo.payload_unreadable(), "still blocked");
        assert_eq!(store.get(&key).await.expect("read"), Some(oversized.clone()));

        // Once the stored value is readable again, a reload clears
        // the block and edits persist normally.
        let valid = serde_json::json!({"items": [{"id": "tt-fixed", "type": "movie", "name": "Fixed", "markedAtEpochMs": 7}]});
        store.put(&key, &valid.to_string()).await.expect("repair");
        repo.clear_local_state();
        repo.ensure_loaded().await.expect("reload after repair");
        assert!(!repo.payload_unreadable());
        assert!(repo.is_watched("tt-fixed", "movie", None, None));
        let token = repo.token();
        repo.mark_watched(&token, &[witem("tt2", "movie", None, None, 0)])
            .await
            .expect("edit after repair");
        let raw = store.get(&key).await.expect("read").expect("payload");
        assert!(raw.contains("tt2"), "edits persist again once readable: {raw}");
    }

    // NOT execution-compared — mirrors WatchedRepository.kt:723,731-745;
    // WatchedRepositoryTest.kt:244. Provider rows never surface under
    // the forced Nuvio source and round-trip untouched (Q3).
    #[tokio::test]
    async fn watched_provider_snapshots_isolated_and_preserved() {
        let (repo, store, _clock) = sut(5_000);
        let provider_item = witem("provider-only", "movie", None, None, 42);
        let payload = StoredWatchedPayload {
            provider_payloads: BTreeMap::from([(
                "trakt".to_string(),
                ruvio_models::StoredProviderWatchedPayload {
                    items: vec![provider_item],
                    dirty_watched_keys: BTreeSet::from(["movie:provider-only:-1:-1".to_string()]),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let before = serde_json::to_value(&payload).expect("value");
        store
            .put(&watched_payload_key(1), &serde_json::to_string(&payload).expect("text"))
            .await
            .expect("seed");
        let token = loaded_token(&repo).await;
        assert!(!repo.is_watched("provider-only", "movie", None, None));

        // Mutate + persist: provider subtree survives byte-field-for-byte.
        repo.mark_watched(&token, &[witem("tt-local", "movie", None, None, 0)])
            .await
            .expect("mark");
        let raw = store.get(&watched_payload_key(1)).await.expect("read").expect("payload");
        let after: serde_json::Value = serde_json::from_str(&raw).expect("parse");
        assert_eq!(after["providerPayloads"], before["providerPayloads"]);
    }

    // NOT execution-compared — mirrors WatchedRepository.kt:789-794;
    // WatchedRepositoryTest.kt:222.
    #[tokio::test]
    async fn playback_completion_mark_skips_tracker_mirror() {
        // Pure flag semantics mirror the Kotlin test directly.
        assert!(!crate::watched::should_mirror_watched_mark_to_trackers(
            WatchedTrackerHistorySync::Skip,
            true
        ));
        assert!(crate::watched::should_mirror_watched_mark_to_trackers(
            WatchedTrackerHistorySync::Mirror,
            true
        ));

        let (repo, _store, _clock) = sut(777_000);
        let token = loaded_token(&repo).await;
        let item = witem("tt1", "movie", None, None, 123);
        repo.mark_watched_from_playback_completion(&token, &item, true)
            .await
            .expect("completion mark");
        let items = repo.snapshot().items;
        assert_eq!(items.len(), 1);
        // Batch core stamps clock now (Kotlin overwrites caller ts).
        assert_eq!(items[0].marked_at_epoch_ms, 777_000);
        assert!(repo.dirty_keys().contains(&watched_item_key("movie", "tt1", None, None)));
    }

    // NOT execution-compared — Q3 watched-side assertion (design
    // Appendix A): effective source forced to Nuvio even with
    // imported provider credentials present.
    #[tokio::test]
    async fn watched_effective_source_forced_nuvio_even_with_imported_credentials() {
        let (repo, store, _clock) = sut(5_000);
        let payload = StoredWatchedPayload {
            provider_payloads: BTreeMap::from([(
                "trakt".to_string(),
                ruvio_models::StoredProviderWatchedPayload {
                    items: vec![witem("provider-only", "movie", None, None, 42)],
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        store
            .put(&watched_payload_key(1), &serde_json::to_string(&payload).expect("text"))
            .await
            .expect("seed");
        repo.ensure_loaded().await.expect("load");
        assert_eq!(repo.active_source(), ruvio_models::WatchProgressSource::NuvioSync);
        assert!(!repo.is_watched("provider-only", "movie", None, None));
    }

    #[tokio::test]
    async fn watched_corrupt_payload_preserved_and_sync_blocked() {
        // Kotlin `WatchedRepository.kt:238-240` decodes corrupt JSON
        // to empty with no write-back at load. Same Ruvio rule as
        // oversized: preserve the original value, block sync, and
        // never overwrite it with a later edit.
        let (repo, store, _clock) = sut(5_000);
        let key = watched_payload_key(1);
        store.put(&key, "{not json").await.expect("seed");
        repo.ensure_loaded().await.expect("load");
        assert!(repo.is_loaded());
        assert!(repo.snapshot().items.is_empty());
        assert!(repo.payload_unreadable());
        assert!(repo.snapshot().payload_unreadable);
        assert_eq!(store.get(&key).await.expect("read"), Some("{not json".to_string()));

        let token = repo.token();
        let err = repo
            .mark_watched(&token, &[witem("tt1", "movie", None, None, 0)])
            .await
            .expect_err("edit while unreadable must error");
        assert!(
            matches!(err, WatchedError::PayloadUnreadable(_)),
            "{err:?}"
        );
        assert!(!repo.is_watched("tt1", "movie", None, None), "no edit applied");
        assert_eq!(store.get(&key).await.expect("read"), Some("{not json".to_string()),
            "edit must not overwrite the unreadable original");
    }

    #[tokio::test]
    async fn unknown_fields_survive_repository_round_trip() {
        let (repo, store, _clock) = sut(5_000);
        store
            .put(&watched_payload_key(1), r#"{"items":[{"id":"tt1","type":"movie","name":"M","markedAtEpochMs":7,"futureItemField":true}],"futureTopField":9}"#)
            .await
            .expect("seed");
        let token = loaded_token(&repo).await;
        repo.mark_watched(&token, &[witem("tt2", "movie", None, None, 0)])
            .await
            .expect("mark");
        let raw = store.get(&watched_payload_key(1)).await.expect("read").expect("payload");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("parse");
        assert_eq!(value["futureTopField"], serde_json::json!(9));
        let item = value["items"].as_array().expect("items").iter().find(|i| i["id"] == "tt1").expect("item");
        assert_eq!(item["futureItemField"], serde_json::json!(true));
    }

    #[tokio::test]
    async fn stale_token_is_rejected() {
        let (repo, _store, _clock) = sut(5_000);
        let stale = repo.token();
        repo.ensure_loaded().await.expect("load");
        // Token captured before load has the pre-load generation.
        let result = repo.mark_watched(&stale, &[witem("tt1", "movie", None, None, 0)]).await;
        assert!(matches!(result, Err(WatchedError::StaleToken)));
        let fresh = repo.token();
        let switched = repo.on_profile_changed(2).await.expect("switch");
        assert_ne!(fresh, switched);
        assert!(matches!(
            repo.mark_watched(&fresh, &[witem("tt1", "movie", None, None, 0)]).await,
            Err(WatchedError::StaleToken)
        ));
    }
}
