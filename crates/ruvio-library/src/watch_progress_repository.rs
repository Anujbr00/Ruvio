//! `WatchProgressRepository` local core. Ports the local (non-sync)
//! parts of `features/watchprogress/WatchProgressRepository.kt`:
//! payload load/persist (codec migration on decode —
//! `WatchProgressCodec`, WatchProgressRules.kt:28-81), playback
//! upsert/flush with the store gate + completion rules
//! (`:1193-1491`), external-entry application (`:1225`), clearing /
//! scoped removal (`:1241-1318`), lookups, dirty-key and delta-field
//! bookkeeping, the remote-write dedup decision
//! (`RemoteProgressWriteDeduplicator`, `:212-243`), and the
//! source projection (`WatchProgressSourceProjection.kt`).
//! Provider-source state, metadata resolution/enrichment, and all
//! remote push/pull are sync/shell-phase work deferred by design
//! (§7 step 3); dirty keys and delta fields are maintained exactly
//! as Kotlin does so that phase attaches without a format change.
//! (Phase 4 step 8 note: the pure metadata projection itself is
//! now ported in `crate::metadata_projection`; resolution fetches
//! remain details-phase work.)
//!
//! Approved divergences (docs/phase3-design.md Appendix A):
//! - Q1: the payload key is the importer-produced
//!   `watch_progress_watch_progress_payload_<profileId>` (Kotlin
//!   `watch_progress_payload_<id>`, WatchProgressStorage.android.kt:8,17-18,
//!   with the `watch_progress_` migration prefix).
//! - Q3: the effective source is always Nuvio Sync
//!   (`active_source()`); no stored preference is ever read or
//!   rewritten by this repository.
//! - Unreadable (corrupt) payloads: Kotlin's codec decodes to empty
//!   with no write-back (WatchProgressRules.kt:37-55). Ruvio keeps
//!   the original stored value verbatim, refuses edits with
//!   [`ProgressError::PayloadUnreadable`] while unreadable, and the
//!   sync client refuses watched/progress pushes by inspecting the
//!   persisted payload directly — the same rule as the watched
//!   repository (step-3 amendment, Part A hardening). The progress
//!   codec has no oversized guard in Kotlin, so none is applied
//!   here: a decodable payload of any size loads.
//!
//! Profile routing mirrors Kotlin: an upsert whose target profile
//! is not the loaded profile writes that profile's stored payload
//! directly (`upsertStoredProfileProgress`, `:1491-1513`) — this is
//! the player-exit-after-profile-switch flush path, so upserts take
//! no profile token. Mutation order: update in-memory → publish
//! snapshot → persist whole payload.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use ruvio_config::Clock;
use ruvio_models::{
    completion_fraction_for, is_watch_progress_complete, should_store_progress,
    StoredWatchProgressPayload, WatchProgressEntry, WatchProgressSource,
    WATCH_PROGRESS_SOURCE_LOCAL,
};
use ruvio_storage::{KeyValueStore, StoreError};

use crate::continue_watching_preferences::{
    clear_dismissed_keys_best_effort, DismissedNextUpClearHook,
};
use crate::continuity::DEFAULT_CONTINUE_WATCHING_LIMIT;
use crate::progress::{
    continue_watching_entries, migrated_progress_payload, newest_by_progress_key,
    resolve_identity_for_upsert, resolve_progress_for_video, resolved_progress_key,
    resume_entry_for_series as resume_entry_for_series_list,
    should_cascade_completed_progress_to_watched_history, watch_progress_freshness_cmp,
    with_resolved_progress_key,
};
use crate::watched_repository::{ProfileToken, WatchedError};
use crate::watching_actions::ProgressClearHook;

/// Errors returned by the repository's async operations.
#[derive(Debug, thiserror::Error)]
pub enum ProgressError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The stored payload is unreadable (corrupt): the edit is
    /// refused and nothing was applied or persisted, so the
    /// original stored value survives verbatim. Carries the payload
    /// key. (Part A hardening, mirroring `WatchedError`.)
    #[error("stored payload unreadable, edit refused: {0}")]
    PayloadUnreadable(String),
}

pub type ProgressResult<T> = Result<T, ProgressError>;

/// Importer-aligned payload key (Q1-A): Kotlin key
/// `watch_progress_payload_<profileId>` under the `watch_progress_`
/// migration prefix.
pub fn watch_progress_payload_key(profile_id: i64) -> String {
    format!("watch_progress_watch_progress_payload_{profile_id}")
}

/// Published snapshot (Kotlin `WatchProgressUiState` local core).
#[derive(Debug, Clone, PartialEq)]
pub struct WatchProgressSnapshot {
    /// Entries sorted by `lastUpdatedEpochMs` descending (Kotlin
    /// `publish`, WatchProgressRepository.kt:1562-1572).
    pub entries: Vec<WatchProgressEntry>,
    pub progress_keys: BTreeSet<String>,
    pub dirty_keys: BTreeSet<String>,
    pub is_loaded: bool,
    pub has_loaded_remote_progress: bool,
    pub source: WatchProgressSource,
    /// Stored payload corrupt at load: original preserved,
    /// persistence suppressed, sync blocked (see module doc).
    pub payload_unreadable: bool,
}

impl Default for WatchProgressSnapshot {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            progress_keys: BTreeSet::new(),
            dirty_keys: BTreeSet::new(),
            is_loaded: false,
            has_loaded_remote_progress: false,
            // NOTE: `WatchProgressSource::default()` is Trakt (Kotlin
            // `WatchProgressSource` default); the effective source is
            // forced Nuvio Sync (Q3), so this is explicit.
            source: WatchProgressSource::NuvioSync,
            payload_unreadable: false,
        }
    }
}

/// Playback upsert inputs (Kotlin `WatchProgressPlaybackSession` +
/// `PlayerPlaybackSnapshot`, WatchProgressRepository.kt:1363-1404).
#[derive(Debug, Clone, Default)]
pub struct PlaybackProgressInput {
    /// Profile the playback session belongs to; may differ from the
    /// loaded profile after a switch (flush routing, `:1420`).
    pub target_profile_id: i64,
    pub content_type: String,
    pub parent_meta_id: String,
    pub parent_meta_type: String,
    pub video_id: String,
    pub title: String,
    pub logo: Option<String>,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub episode_title: Option<String>,
    pub episode_thumbnail: Option<String>,
    pub provider_name: Option<String>,
    pub provider_addon_id: Option<String>,
    pub last_stream_title: Option<String>,
    pub last_stream_subtitle: Option<String>,
    pub pause_description: Option<String>,
    pub last_source_url: Option<String>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub is_ended: bool,
    pub content_end_percent: Option<f64>,
}

/// Outcome of [`WatchProgressRepository::upsert_playback_progress`].
#[derive(Debug, Clone, PartialEq)]
pub enum UpsertOutcome {
    /// Below the store gate and not completed (`:1385-1387`).
    SkippedStoreGate,
    /// Identical remote-designated write inside the dedup window
    /// (`:1428-1440`, `:1450-1460`); nothing was written locally.
    SkippedDuplicate,
    /// Written to a non-active profile's stored payload (`:1491`).
    StoredProfile(WatchProgressEntry),
    /// Written to the active profile; `cascade_to_watched` mirrors
    /// `shouldCascadeCompletedProgressToWatchedHistory` (`:1482-1489`).
    Stored {
        entry: WatchProgressEntry,
        cascade_to_watched: bool,
    },
    /// Completed with no duration while syncing (`:1463-1467`): the
    /// entry was cleared from progress instead of stored; the
    /// caller cascades it to watched (Kotlin calls
    /// `WatchingActions.onProgressEntryUpdated` inline).
    CompletedCleared { entry: WatchProgressEntry },
}

struct Inner {
    profile_id: i64,
    generation: u64,
    has_loaded: bool,
    /// Insertion-ordered entries keyed by resolved progress key
    /// (Kotlin `entriesByProgressKey` linked map; re-put keeps
    /// position, value replaced).
    entries: Vec<(String, WatchProgressEntry)>,
    dirty_keys: BTreeSet<String>,
    last_successful_push_epoch_ms: i64,
    delta_cursor_event_id: i64,
    delta_initialized: bool,
    /// Unknown top-level payload fields, re-emitted verbatim on
    /// persist (forward-compat; mirrors modelling `extra`).
    payload_extra: BTreeMap<String, serde_json::Value>,
    /// Stored payload corrupt at load (see module doc).
    payload_unreadable: bool,
    published: WatchProgressSnapshot,
}

impl Inner {
    fn new(profile_id: i64) -> Self {
        Self {
            profile_id,
            generation: 0,
            has_loaded: false,
            entries: Vec::new(),
            dirty_keys: BTreeSet::new(),
            last_successful_push_epoch_ms: 0,
            delta_cursor_event_id: 0,
            delta_initialized: false,
            payload_extra: BTreeMap::new(),
            payload_unreadable: false,
            published: WatchProgressSnapshot::default(),
        }
    }

    fn reset(&mut self) {
        self.entries.clear();
        self.dirty_keys.clear();
        self.last_successful_push_epoch_ms = 0;
        self.delta_cursor_event_id = 0;
        self.delta_initialized = false;
        self.payload_extra.clear();
        self.payload_unreadable = false;
        self.published = WatchProgressSnapshot::default();
    }

    fn entry_index(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|(k, _)| k == key)
    }

    fn upsert_entry(&mut self, entry: &WatchProgressEntry) {
        // Kotlin `upsertLocalEntry` resolves the key onto the entry.
        let entry = with_resolved_progress_key(entry);
        let key = resolved_progress_key(&entry);
        match self.entry_index(&key) {
            Some(pos) => self.entries[pos].1 = entry,
            None => self.entries.push((key, entry)),
        }
    }

    fn remove_entry(&mut self, key: &str) -> Option<WatchProgressEntry> {
        self.dirty_keys.remove(key);
        let pos = self.entry_index(key)?;
        Some(self.entries.remove(pos).1)
    }

    fn values(&self) -> Vec<WatchProgressEntry> {
        self.entries.iter().map(|(_, e)| e.clone()).collect()
    }
}

fn publish(inner: &mut Inner) {
    let mut entries = inner.values();
    // Kotlin `sortedByDescending` is stable; Vec::sort_by is stable too.
    entries.sort_by(|a, b| b.last_updated_epoch_ms.cmp(&a.last_updated_epoch_ms));
    let progress_keys: BTreeSet<String> =
        entries.iter().map(resolved_progress_key).collect();
    inner.published = WatchProgressSnapshot {
        entries,
        progress_keys,
        dirty_keys: inner.dirty_keys.clone(),
        is_loaded: inner.has_loaded,
        // Remote readiness flips only in the sync phase (pull).
        has_loaded_remote_progress: false,
        source: WatchProgressSource::NuvioSync,
        payload_unreadable: inner.payload_unreadable,
    };
}

/// Codec encode (`WatchProgressCodec.encodePayload`,
/// WatchProgressRules.kt:62-81): newest per key, freshness order.
fn encode_payload(
    entries: &[WatchProgressEntry],
    last_successful_push_epoch_ms: i64,
    delta_cursor_event_id: i64,
    delta_initialized: bool,
    dirty_progress_keys: BTreeSet<String>,
    extra: BTreeMap<String, serde_json::Value>,
) -> StoredWatchProgressPayload {
    let mut entries = newest_by_progress_key(entries);
    entries.sort_by(|a, b| watch_progress_freshness_cmp(b, a));
    StoredWatchProgressPayload {
        entries,
        last_successful_push_epoch_ms,
        delta_cursor_event_id,
        delta_initialized,
        dirty_progress_keys,
        extra,
    }
}

/// Codec decode (`WatchProgressCodec.decodePayload`,
/// WatchProgressRules.kt:37-55) over an already-parsed payload:
/// migration + newest-per-key + dirty intersection. Returns `None`
/// when the text is not valid payload JSON (corrupt).
fn decode_payload_text(text: &str) -> Option<StoredWatchProgressPayload> {
    let parsed: StoredWatchProgressPayload = serde_json::from_str(text).ok()?;
    Some(migrated_progress_payload(&parsed))
}

/// Acknowledges pushed entries against the dirty set (Kotlin
/// `acknowledgeCurrentProfilePush`, WatchProgressRepository.kt:1632-1645):
/// a dirty key is dropped when the pushed row is at least as fresh
/// as the local one. Used by the sync phase; kept pure here.
pub fn acknowledge_successful_progress_push(
    entries_by_key: &BTreeMap<String, WatchProgressEntry>,
    dirty_keys: &BTreeSet<String>,
    pushed: &[WatchProgressEntry],
) -> BTreeSet<String> {
    let mut remaining = dirty_keys.clone();
    for pushed_entry in pushed {
        let key = resolved_progress_key(pushed_entry);
        let acknowledged = match entries_by_key.get(&key) {
            None => true,
            Some(current) => current.last_updated_epoch_ms <= pushed_entry.last_updated_epoch_ms,
        };
        if acknowledged {
            remaining.remove(&key);
        }
    }
    remaining
}

/// `RemoteProgressWriteDeduplicator` (WatchProgressRepository.kt:212-243):
/// suppresses re-sending an identical (modulo timestamp) write for
/// the same profile+progress-key inside the window. Pure decision;
/// used by the upsert paths when `sync_remote` is set.
#[derive(Debug)]
pub struct RemoteWriteDeduplicator {
    window_ms: i64,
    recent: Mutex<BTreeMap<(i64, String), (WatchProgressEntry, i64)>>,
}

impl Default for RemoteWriteDeduplicator {
    fn default() -> Self {
        // WATCH_PROGRESS_REMOTE_WRITE_DEDUP_WINDOW_MS = 5_000 (:60).
        Self::with_window_ms(5_000)
    }
}

impl RemoteWriteDeduplicator {
    pub fn with_window_ms(window_ms: i64) -> Self {
        Self { window_ms, recent: Mutex::new(BTreeMap::new()) }
    }

    pub fn should_send(
        &self,
        profile_id: i64,
        entry: &WatchProgressEntry,
        now_epoch_ms: i64,
    ) -> bool {
        let mut recent = self.recent.lock().unwrap();
        recent.retain(|_, (_, sent_at)| {
            let elapsed = now_epoch_ms - *sent_at;
            !(elapsed < 0 || elapsed >= self.window_ms)
        });
        let key = (profile_id, resolved_progress_key(entry));
        let mut normalized = entry.clone();
        normalized.last_updated_epoch_ms = 0;
        if let Some((previous, _)) = recent.get(&key) {
            if *previous == normalized {
                return false;
            }
        }
        recent.insert(key, (normalized, now_epoch_ms));
        true
    }

    pub fn clear(&self) {
        self.recent.lock().unwrap().clear();
    }
}

/// Local-core watch progress repository (see module doc).
pub struct WatchProgressRepository {
    store: Arc<dyn KeyValueStore>,
    clock: Arc<dyn Clock>,
    state: RwLock<Inner>,
    persist_lock: tokio::sync::Mutex<()>,
    remote_write_deduplicator: RemoteWriteDeduplicator,
    /// Dismissed continue-watching clearing on accepted series
    /// upserts (Kotlin `WatchProgressRepository.kt:1459-1461`);
    /// wired in step 4 with the CW preferences repository.
    dismissed_clear_hook: Option<Arc<dyn DismissedNextUpClearHook>>,
}

impl WatchProgressRepository {
    pub fn new(store: Arc<dyn KeyValueStore>, clock: Arc<dyn Clock>, profile_id: i64) -> Self {
        Self {
            store,
            clock,
            state: RwLock::new(Inner::new(profile_id)),
            persist_lock: tokio::sync::Mutex::new(()),
            remote_write_deduplicator: RemoteWriteDeduplicator::default(),
            dismissed_clear_hook: None,
        }
    }

    /// Attach the dismissed-ContinueWatching-clear hook invoked by
    /// accepted series upserts (step 4).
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
        ProfileToken { profile_id: inner.profile_id, generation: inner.generation }
    }

    pub fn is_loaded(&self) -> bool {
        self.state.read().unwrap().has_loaded
    }

    /// Forced effective source (Q3): always Nuvio Sync.
    pub fn active_source(&self) -> WatchProgressSource {
        WatchProgressSource::NuvioSync
    }

    /// Whether the stored payload was corrupt at load: original
    /// value preserved, persistence suppressed, sync blocked.
    /// Clears when a reload finds a readable payload.
    pub fn payload_unreadable(&self) -> bool {
        self.state.read().unwrap().payload_unreadable
    }

    /// Current published snapshot (post-load). Before load: empty.
    pub fn snapshot(&self) -> WatchProgressSnapshot {
        self.state.read().unwrap().published.clone()
    }

    pub fn dirty_keys(&self) -> BTreeSet<String> {
        self.state.read().unwrap().dirty_keys.clone()
    }

    pub async fn ensure_loaded(&self) -> ProgressResult<()> {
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
    /// in-memory state first, generation bumped). Same-profile calls
    /// after load are no-ops, mirroring Kotlin `onProfileChanged`.
    pub async fn on_profile_changed(&self, profile_id: i64) -> ProgressResult<ProfileToken> {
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
    /// support; Kotlin `clearLocalState`). Also clears the remote
    /// write deduplicator, as Kotlin does.
    pub fn clear_local_state(&self) {
        let mut inner = self.state.write().unwrap();
        inner.reset();
        inner.has_loaded = false;
        inner.generation += 1;
        drop(inner);
        self.remote_write_deduplicator.clear();
    }

    async fn load_from_disk(&self, profile_id: i64) -> ProgressResult<()> {
        let key = watch_progress_payload_key(profile_id);
        let mut payload_unreadable = false;
        let stored: Option<StoredWatchProgressPayload> = match self.store.get(&key).await? {
            None => None,
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    match decode_payload_text(trimmed) {
                        Some(payload) => Some(payload),
                        None => {
                            // Kotlin codec: corrupt → empty default, no
                            // write-back (WatchProgressRules.kt:37-55).
                            // Ruvio additionally preserves + blocks sync.
                            tracing::warn!("corrupt watch progress payload; starting empty, stored value preserved, sync blocked");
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
            for entry in &payload.entries {
                inner.upsert_entry(entry);
            }
            let restored_keys: BTreeSet<String> =
                inner.entries.iter().map(|(k, _)| k.clone()).collect();
            inner.dirty_keys = payload
                .dirty_progress_keys
                .iter()
                .filter(|k| restored_keys.contains(*k))
                .cloned()
                .collect();
            inner.payload_extra = payload.extra.clone();
        }
        publish(&mut inner);
        Ok(())
    }

    /// Refuse edits while the stored payload is unreadable
    /// (Part A): mutating calls surface
    /// [`ProgressError::PayloadUnreadable`] and apply nothing.
    /// Applies to the active profile's payload; the
    /// stored-profile write path guards its own target payload.
    fn ensure_writable(&self) -> ProgressResult<()> {
        let inner = self.state.read().unwrap();
        if inner.payload_unreadable {
            return Err(ProgressError::PayloadUnreadable(
                watch_progress_payload_key(inner.profile_id),
            ));
        }
        Ok(())
    }

    async fn persist(&self) -> ProgressResult<()> {
        let _guard = self.persist_lock.lock().await;
        let (key, text) = {
            let inner = self.state.read().unwrap();
            if inner.payload_unreadable {
                // Backstop: never overwrite an unreadable stored
                // payload with in-memory state (mutators guard at
                // entry via `ensure_writable`).
                return Err(ProgressError::PayloadUnreadable(
                    watch_progress_payload_key(inner.profile_id),
                ));
            }
            let payload = encode_payload(
                &inner.values(),
                inner.last_successful_push_epoch_ms,
                inner.delta_cursor_event_id,
                inner.delta_initialized,
                inner.dirty_keys.clone(),
                inner.payload_extra.clone(),
            );
            (
                watch_progress_payload_key(inner.profile_id),
                serde_json::to_string(&payload).map_err(StoreError::Serde)?,
            )
        };
        self.store.put(&key, &text).await?;
        Ok(())
    }

    /// Playback upsert/flush (Kotlin `upsertPlaybackProgress` /
    /// `flushPlaybackProgress` → `upsert`, :1193-1219,1363-1491).
    /// `persist=false` keeps the change in memory only (Kotlin's
    /// non-persisting ticks); `sync_remote` gates the dedup decision
    /// and the completed-no-duration special case (remote push
    /// itself is sync-phase work).
    pub async fn upsert_playback_progress(
        &self,
        input: &PlaybackProgressInput,
        persist: bool,
        sync_remote: bool,
    ) -> ProgressResult<UpsertOutcome> {
        self.ensure_loaded().await?;
        let position_ms = input.position_ms.max(0);
        let duration_ms = input.duration_ms.max(0);
        // Only the active source has a say, and the forced Nuvio
        // source has no provider threshold (`:552-562`): the credits
        // fraction is the only input (`:1371-1374`).
        let completion_fraction = completion_fraction_for(input.content_end_percent);
        let is_completed =
            is_watch_progress_complete(position_ms, duration_ms, input.is_ended, completion_fraction);
        if !is_completed && !should_store_progress(position_ms, duration_ms) {
            return Ok(UpsertOutcome::SkippedStoreGate);
        }

        let candidate = WatchProgressEntry {
            content_type: input.content_type.clone(),
            parent_meta_id: input.parent_meta_id.clone(),
            parent_meta_type: input.parent_meta_type.clone(),
            video_id: input.video_id.clone(),
            title: input.title.clone(),
            logo: input.logo.clone(),
            poster: input.poster.clone(),
            background: input.background.clone(),
            season_number: input.season_number,
            episode_number: input.episode_number,
            episode_title: input.episode_title.clone(),
            episode_thumbnail: input.episode_thumbnail.clone(),
            last_position_ms: if is_completed && duration_ms > 0 { duration_ms } else { position_ms },
            duration_ms,
            last_updated_epoch_ms: self.clock.now_epoch_ms(),
            provider_name: input.provider_name.clone(),
            provider_addon_id: input.provider_addon_id.clone(),
            last_stream_title: input.last_stream_title.clone(),
            last_stream_subtitle: input.last_stream_subtitle.clone(),
            pause_description: input.pause_description.clone(),
            last_source_url: input.last_source_url.clone(),
            is_completed,
            completion_fraction,
            source: WATCH_PROGRESS_SOURCE_LOCAL.to_string(),
            ..Default::default()
        }
        .normalized_completion();

        let current_profile_id = self.state.read().unwrap().profile_id;
        if input.target_profile_id != current_profile_id {
            // Player-exit flush after a profile switch: write into
            // the session profile's stored payload (`:1420-1445`).
            let resolved = self
                .resolve_stored_profile_identity(input.target_profile_id, &candidate)
                .await?;
            if sync_remote
                && !self.remote_write_deduplicator.should_send(
                    input.target_profile_id,
                    &resolved,
                    candidate.last_updated_epoch_ms,
                )
            {
                return Ok(UpsertOutcome::SkippedDuplicate);
            }
            let entry = if persist {
                self.upsert_stored_profile_progress(input.target_profile_id, &resolved)
                    .await?
            } else {
                resolved
            };
            return Ok(UpsertOutcome::StoredProfile(entry));
        }

        let entry = {
            let inner = self.state.read().unwrap();
            resolve_identity_for_upsert(&inner.values(), &candidate)
        };
        if sync_remote
            && !self.remote_write_deduplicator.should_send(
                current_profile_id,
                &entry,
                candidate.last_updated_epoch_ms,
            )
        {
            return Ok(UpsertOutcome::SkippedDuplicate);
        }

        // Part A: edits over an unreadable payload are refused
        // outright (nothing applied), whatever the persist flag.
        self.ensure_writable()?;

        // Kotlin clears dismissed continue-watching keys for
        // series content here (`WatchProgressRepository.kt:1459-1461`).
        if entry.parent_meta_type.eq_ignore_ascii_case("series") {
            if let Some(hook) = &self.dismissed_clear_hook {
                clear_dismissed_keys_best_effort(hook, &[entry.parent_meta_id.clone()]).await;
            }
        }

        if sync_remote && entry.is_completed && entry.duration_ms <= 0 {
            // No duration to sync (MX Player completion): clear the
            // progress row and let the caller cascade to watched,
            // exactly like "Mark as watched" (`:1463-1467`).
            self.clear_progress(std::slice::from_ref(&entry.video_id), Some(&entry.parent_meta_id))
                .await?;
            return Ok(UpsertOutcome::CompletedCleared { entry });
        }

        let cascade = should_cascade_completed_progress_to_watched_history(&entry, false);
        {
            let mut inner = self.state.write().unwrap();
            inner.upsert_entry(&entry);
            inner.dirty_keys.insert(resolved_progress_key(&entry));
            publish(&mut inner);
        }
        if persist {
            self.persist().await?;
        }
        Ok(UpsertOutcome::Stored { entry, cascade_to_watched: cascade })
    }

    /// Applies entries from an external source (Kotlin
    /// `applyExternalProgress`, :1225-1239): identity-resolved, and
    /// only when fresher than the local row. Does not dirty keys —
    /// the rows already live outside this device's pending set.
    /// Returns whether anything changed.
    pub async fn apply_external_progress(
        &self,
        entries: &[WatchProgressEntry],
    ) -> ProgressResult<bool> {
        self.ensure_loaded().await?;
        if entries.is_empty() {
            return Ok(false);
        }
        self.ensure_writable()?;
        let mut changed = false;
        for candidate in entries {
            let resolved = {
                let inner = self.state.read().unwrap();
                resolve_identity_for_upsert(&inner.values(), candidate)
            };
            let key = resolved_progress_key(&resolved);
            let existing_ts = {
                let inner = self.state.read().unwrap();
                inner
                    .entry_index(&key)
                    .map(|pos| inner.entries[pos].1.last_updated_epoch_ms)
            };
            if let Some(existing_ts) = existing_ts {
                if existing_ts >= resolved.last_updated_epoch_ms {
                    continue;
                }
            }
            {
                let mut inner = self.state.write().unwrap();
                inner.upsert_entry(&resolved);
            }
            changed = true;
        }
        if changed {
            {
                let mut inner = self.state.write().unwrap();
                publish(&mut inner);
            }
            self.persist().await?;
        }
        Ok(changed)
    }

    /// Clears progress rows by video id, optionally scoped to one
    /// parent (`clearProgress`, :1245-1278; Nuvio branch). Returns
    /// the number of rows removed.
    pub async fn clear_progress(
        &self,
        video_ids: &[String],
        parent_meta_id: Option<&str>,
    ) -> ProgressResult<usize> {
        self.ensure_loaded().await?;
        if video_ids.is_empty() {
            return Ok(0);
        }
        self.ensure_writable()?;
        let id_set: BTreeSet<&str> = video_ids.iter().map(|s| s.as_str()).collect();
        let removed_keys: Vec<String> = {
            let mut inner = self.state.write().unwrap();
            let keys: Vec<String> = inner
                .entries
                .iter()
                .filter(|(_, e)| {
                    id_set.contains(e.video_id.as_str())
                        && (parent_meta_id.is_none() || parent_meta_id == Some(e.parent_meta_id.as_str()))
                })
                .map(|(k, _)| k.clone())
                .collect();
            for key in &keys {
                inner.remove_entry(key);
            }
            keys
        };
        let count = removed_keys.len();
        if count > 0 {
            {
                let mut inner = self.state.write().unwrap();
                publish(&mut inner);
            }
            self.persist().await?;
        }
        Ok(count)
    }

    /// Removes progress rows for a content, optionally scoped to one
    /// episode (`removeProgress`, :1280-1317; Nuvio branch). A
    /// season without an episode (or vice versa) still removes the
    /// whole content, mirroring Kotlin. Returns rows removed.
    pub async fn remove_progress(
        &self,
        content_id: &str,
        season_number: Option<i64>,
        episode_number: Option<i64>,
    ) -> ProgressResult<usize> {
        self.ensure_loaded().await?;
        let normalized = content_id.trim();
        if normalized.is_empty() {
            return Ok(0);
        }
        self.ensure_writable()?;
        let scoped = season_number.is_some() && episode_number.is_some();
        let removed_keys: Vec<String> = {
            let mut inner = self.state.write().unwrap();
            let keys: Vec<String> = inner
                .entries
                .iter()
                .filter(|(_, e)| {
                    if e.parent_meta_id != normalized {
                        false
                    } else if scoped {
                        e.season_number == season_number && e.episode_number == episode_number
                    } else {
                        true
                    }
                })
                .map(|(k, _)| k.clone())
                .collect();
            for key in &keys {
                inner.remove_entry(key);
            }
            keys
        };
        let count = removed_keys.len();
        if count > 0 {
            {
                let mut inner = self.state.write().unwrap();
                publish(&mut inner);
            }
            self.persist().await?;
        }
        Ok(count)
    }

    /// `progressForVideo` (`:1319-1332`).
    pub async fn progress_for_video(
        &self,
        video_id: &str,
        parent_meta_id: Option<&str>,
        season_number: Option<i64>,
        episode_number: Option<i64>,
    ) -> ProgressResult<Option<WatchProgressEntry>> {
        self.ensure_loaded().await?;
        let inner = self.state.read().unwrap();
        Ok(resolve_progress_for_video(
            &inner.values(),
            video_id,
            parent_meta_id,
            season_number,
            episode_number,
        ))
    }

    /// `resumeEntryForSeries` (`:1334-1337`).
    pub async fn resume_entry_for_series(
        &self,
        meta_id: &str,
    ) -> ProgressResult<Option<WatchProgressEntry>> {
        self.ensure_loaded().await?;
        let inner = self.state.read().unwrap();
        Ok(resume_entry_for_series_list(&inner.values(), meta_id))
    }

    /// `continueWatching` (`:1339-1342`): domain selection over the
    /// local entries with the default limit
    /// (`ContinueWatchingLimit`).
    pub async fn continue_watching(&self) -> ProgressResult<Vec<WatchProgressEntry>> {
        self.ensure_loaded().await?;
        let inner = self.state.read().unwrap();
        Ok(continue_watching_entries(
            &inner.values(),
            DEFAULT_CONTINUE_WATCHING_LIMIT,
        ))
    }

    /// Current local entries in insertion order (the projection
    /// input for `project_watch_progress_source_entries`).
    pub async fn current_entries(&self) -> ProgressResult<Vec<WatchProgressEntry>> {
        self.ensure_loaded().await?;
        Ok(self.state.read().unwrap().values())
    }

    async fn read_stored_profile(
        &self,
        profile_id: i64,
    ) -> ProgressResult<Option<StoredWatchProgressPayload>> {
        let text = self.store.get(&watch_progress_payload_key(profile_id)).await?;
        match text {
            None => Ok(None),
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(decode_payload_text(trimmed).unwrap_or_default()))
                }
            }
        }
    }

    async fn resolve_stored_profile_identity(
        &self,
        profile_id: i64,
        entry: &WatchProgressEntry,
    ) -> ProgressResult<WatchProgressEntry> {
        let stored = self.read_stored_profile(profile_id).await?;
        let entries: Vec<WatchProgressEntry> =
            stored.map(|p| p.entries).unwrap_or_default();
        Ok(resolve_identity_for_upsert(&entries, entry))
    }

    /// Writes an entry into another profile's stored payload
    /// (`upsertStoredProfileProgress`, :1491-1513), preserving that
    /// profile's push/delta fields and dirtying the progress key.
    /// A corrupt target payload is never overwritten (block rule):
    /// the write is refused with
    /// [`ProgressError::PayloadUnreadable`] (Part A).
    async fn upsert_stored_profile_progress(
        &self,
        profile_id: i64,
        entry: &WatchProgressEntry,
    ) -> ProgressResult<WatchProgressEntry> {
        let key = watch_progress_payload_key(profile_id);
        let text = self.store.get(&key).await?;
        let stored: StoredWatchProgressPayload = match &text {
            None => StoredWatchProgressPayload::default(),
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    StoredWatchProgressPayload::default()
                } else {
                    match decode_payload_text(trimmed) {
                        Some(payload) => payload,
                        None => {
                            tracing::warn!(profile_id, "corrupt stored-profile progress payload; write refused");
                            return Err(ProgressError::PayloadUnreadable(key));
                        }
                    }
                }
            }
        };
        let resolved = resolve_identity_for_upsert(&stored.entries, entry);
        let progress_key = resolved_progress_key(&resolved);
        let mut entries: Vec<WatchProgressEntry> = stored
            .entries
            .iter()
            .filter(|e| resolved_progress_key(e) != progress_key)
            .cloned()
            .collect();
        entries.push(resolved.clone());
        let mut dirty = stored.dirty_progress_keys.clone();
        dirty.insert(progress_key);
        let payload = encode_payload(
            &entries,
            stored.last_successful_push_epoch_ms,
            stored.delta_cursor_event_id,
            stored.delta_initialized,
            dirty,
            stored.extra.clone(),
        );
        self.store
            .put(&key, &serde_json::to_string(&payload).map_err(StoreError::Serde)?)
            .await?;
        Ok(resolved)
    }
}

/// Real [`ProgressClearHook`] over [`WatchProgressRepository`]
/// (step-3 wiring of the watched-side toggles): clearing mirrors
/// Kotlin `clearProgress(videoIds, parentMetaId)`.
pub struct WatchProgressClearHook {
    repo: Arc<WatchProgressRepository>,
}

impl WatchProgressClearHook {
    pub fn new(repo: Arc<WatchProgressRepository>) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl ProgressClearHook for WatchProgressClearHook {
    async fn clear_progress(
        &self,
        video_ids: &[String],
        parent_meta_id: &str,
    ) -> Result<(), WatchedError> {
        self.repo
            .clear_progress(video_ids, Some(parent_meta_id))
            .await
            .map_err(|e| match e {
                ProgressError::Store(store_error) => WatchedError::Store(store_error),
                ProgressError::PayloadUnreadable(key) => WatchedError::PayloadUnreadable(key),
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_config::ManualClock;
    use ruvio_models::StoredWatchProgressPayload as Stored;
    use ruvio_storage::MemoryStore;

    const NOW: i64 = 1_704_840_000_000; // 2024-01-10T00:00:00Z

    fn sut(profile_id: i64) -> (WatchProgressRepository, Arc<MemoryStore>, Arc<ManualClock>) {
        let store = Arc::new(MemoryStore::new());
        let clock = Arc::new(ManualClock::at_epoch_ms(NOW));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        (WatchProgressRepository::new(store.clone(), clock_dyn, profile_id), store, clock)
    }

    fn input() -> PlaybackProgressInput {
        PlaybackProgressInput {
            target_profile_id: 1,
            content_type: "series".to_string(),
            parent_meta_id: "tt-show".to_string(),
            parent_meta_type: "series".to_string(),
            video_id: "tt-show:1:1".to_string(),
            title: "Show".to_string(),
            season_number: Some(1),
            episode_number: Some(1),
            episode_title: Some("Pilot".to_string()),
            ..Default::default()
        }
    }

    fn entry(
        parent: &str,
        video_id: &str,
        season: Option<i64>,
        episode: Option<i64>,
        position_ms: i64,
        duration_ms: i64,
        updated: i64,
        completed: bool,
    ) -> WatchProgressEntry {
        WatchProgressEntry {
            content_type: "series".to_string(),
            parent_meta_id: parent.to_string(),
            parent_meta_type: "series".to_string(),
            video_id: video_id.to_string(),
            title: parent.to_string(),
            season_number: season,
            episode_number: episode,
            last_position_ms: position_ms,
            duration_ms,
            last_updated_epoch_ms: updated,
            is_completed: completed,
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors WatchProgressRepository.kt:1363,1385.
    #[tokio::test]
    async fn progress_upsert_thresholds_and_completion() {
        let (repo, _store, _clock) = sut(1);
        repo.ensure_loaded().await.expect("load");

        // Below the 1000 ms store gate, not completed: skipped.
        let mut below = input();
        below.position_ms = 999;
        below.duration_ms = 3_600_000;
        assert_eq!(
            repo.upsert_playback_progress(&below, true, false).await.expect("upsert"),
            UpsertOutcome::SkippedStoreGate
        );
        assert_eq!(repo.snapshot().entries.len(), 0);

        // At the gate: stored, not completed.
        let mut at = input();
        at.position_ms = 1_000;
        at.duration_ms = 3_600_000;
        match repo.upsert_playback_progress(&at, true, false).await.expect("upsert") {
            UpsertOutcome::Stored { entry, cascade_to_watched } => {
                assert!(!entry.is_completed);
                assert!(!cascade_to_watched);
            }
            other => panic!("expected Stored, got {other:?}"),
        }

        // Placeholder duration (120_999) beats ended: never
        // complete, and the store gate rejects it (:1385-1387).
        let mut placeholder = input();
        placeholder.video_id = "tt-show:1:2".to_string();
        placeholder.episode_number = Some(2);
        placeholder.position_ms = 120_999;
        placeholder.duration_ms = 120_999;
        placeholder.is_ended = true;
        assert_eq!(
            repo.upsert_playback_progress(&placeholder, true, false).await.expect("upsert"),
            UpsertOutcome::SkippedStoreGate
        );
        assert_eq!(repo.snapshot().entries.len(), 1, "only the at-gate row stored");

        // Credits fraction 0.85 replaces the 90% rule: 88% completes,
        // and a completed upsert pins position to duration.
        let mut credits = input();
        credits.video_id = "tt-show:1:3".to_string();
        credits.episode_number = Some(3);
        credits.position_ms = 3_168_000; // 88% of 3_600_000
        credits.duration_ms = 3_600_000;
        credits.content_end_percent = Some(85.0);
        match repo.upsert_playback_progress(&credits, true, false).await.expect("upsert") {
            UpsertOutcome::Stored { entry, cascade_to_watched } => {
                assert!(entry.is_completed);
                assert!(cascade_to_watched);
                assert_eq!(entry.last_position_ms, 3_600_000);
                assert_eq!(entry.completion_fraction, Some(0.85));
            }
            other => panic!("expected Stored, got {other:?}"),
        }
    }

    // NOT execution-compared — mirrors WatchProgressRepository.kt:1408,1482;
    // WatchingActions.kt:161.
    #[tokio::test]
    async fn progress_completed_upsert_and_cascade() {
        let (repo, _store, _clock) = sut(1);
        repo.ensure_loaded().await.expect("load");

        // Plain completion at 95%: position pinned to duration,
        // cascade flag set (watched marking is WatchingActions' job,
        // exercised in watching_actions tests).
        let mut done = input();
        done.position_ms = 3_420_000;
        done.duration_ms = 3_600_000;
        match repo.upsert_playback_progress(&done, true, false).await.expect("upsert") {
            UpsertOutcome::Stored { entry, cascade_to_watched } => {
                assert!(entry.is_completed);
                assert_eq!(entry.last_position_ms, 3_600_000);
                assert!(cascade_to_watched);
            }
            other => panic!("expected Stored, got {other:?}"),
        }

        // Completed with no duration while syncing: cleared, not
        // stored (MX Player path, :1463-1467).
        let mut no_duration = input();
        no_duration.video_id = "tt-show:1:9".to_string();
        no_duration.episode_number = Some(9);
        no_duration.position_ms = 0;
        no_duration.duration_ms = 0;
        no_duration.is_ended = true;
        // Seed a row so the clear has something to remove.
        repo.apply_external_progress(&[entry("tt-show", "tt-show:1:9", Some(1), Some(9), 10, 0, 5, false)])
            .await
            .expect("seed");
        match repo.upsert_playback_progress(&no_duration, true, true).await.expect("upsert") {
            UpsertOutcome::CompletedCleared { entry } => {
                assert!(entry.is_completed);
            }
            other => panic!("expected CompletedCleared, got {other:?}"),
        }
        assert!(repo
            .progress_for_video("tt-show:1:9", None, None, None)
            .await
            .expect("lookup")
            .is_none());

        // Same input with sync_remote=false goes through the normal
        // stored-completed path instead.
        match repo.upsert_playback_progress(&no_duration, true, false).await.expect("upsert") {
            UpsertOutcome::Stored { entry, .. } => assert!(entry.is_completed),
            other => panic!("expected Stored, got {other:?}"),
        }
    }

    // NOT execution-compared — mirrors WatchProgressRepository.kt:1225-1232.
    #[tokio::test]
    async fn progress_apply_external_only_when_fresher() {
        let (repo, _store, _clock) = sut(1);
        repo.ensure_loaded().await.expect("load");
        let local = entry("tt-show", "tt-show:1:1", Some(1), Some(1), 100, 3_600_000, 1_000, false);
        assert!(repo.apply_external_progress(&[local.clone()]).await.expect("apply"));
        assert!(repo.dirty_keys().is_empty(), "external rows are not dirtied");

        // Equal timestamp: skipped.
        let mut equal = local.clone();
        equal.last_position_ms = 999_999;
        assert!(!repo.apply_external_progress(&[equal]).await.expect("apply"));
        let got = repo.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").expect("row");
        assert_eq!(got.last_position_ms, 100);

        // Older: skipped. Fresher: applied (still not dirtied).
        let mut older = local.clone();
        older.last_updated_epoch_ms = 500;
        older.last_position_ms = 5;
        assert!(!repo.apply_external_progress(&[older]).await.expect("apply"));
        let mut fresher = local.clone();
        fresher.last_updated_epoch_ms = 2_000;
        fresher.last_position_ms = 777;
        assert!(repo.apply_external_progress(&[fresher]).await.expect("apply"));
        let got = repo.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").expect("row");
        assert_eq!(got.last_position_ms, 777);
        assert!(repo.dirty_keys().is_empty());
    }

    // NOT execution-compared — mirrors WatchProgressRepository.kt:1241,1245,1280.
    #[tokio::test]
    async fn progress_clear_remove_scoping() {
        let (repo, _store, _clock) = sut(1);
        repo.ensure_loaded().await.expect("load");
        repo.apply_external_progress(&[
            entry("tt-show", "tt-show:1:1", Some(1), Some(1), 100, 3_600_000, 100, false),
            entry("tt-show", "tt-show:1:2", Some(1), Some(2), 100, 3_600_000, 200, false),
            entry("tt-other", "tt-show:1:1", Some(1), Some(1), 100, 3_600_000, 300, false),
            entry("tt-show", "tt-show:2:1", Some(2), Some(1), 100, 3_600_000, 400, false),
        ])
        .await
        .expect("seed");

        // clearProgress with a parent filter removes only that parent's row.
        let removed = repo
            .clear_progress(&["tt-show:1:1".to_string()], Some("tt-show"))
            .await
            .expect("clear");
        assert_eq!(removed, 1);
        assert!(repo.progress_for_video("tt-show:1:1", Some("tt-show"), None, None).await.expect("lookup").is_none());
        assert!(repo.progress_for_video("tt-show:1:1", Some("tt-other"), None, None).await.expect("lookup").is_some());

        // removeProgress with season+episode removes just that episode.
        let removed = repo.remove_progress("tt-show", Some(1), Some(2)).await.expect("remove");
        assert_eq!(removed, 1);
        assert!(repo.progress_for_video("tt-show:1:2", None, None, None).await.expect("lookup").is_none());
        assert!(repo.progress_for_video("tt-show:2:1", None, None, None).await.expect("lookup").is_some());

        // Season without episode removes the whole content.
        let removed = repo.remove_progress("tt-show", Some(2), None).await.expect("remove");
        assert_eq!(removed, 1);

        // Blank content id is a no-op.
        assert_eq!(repo.remove_progress("   ", None, None).await.expect("remove"), 0);
        assert_eq!(repo.snapshot().entries.len(), 1, "tt-other row remains");
    }

    // NOT execution-compared — mirrors WatchProgressRepository.kt:1421,1491.
    #[tokio::test]
    async fn progress_non_active_profile_upsert() {
        let (repo, store, _clock) = sut(1);
        repo.ensure_loaded().await.expect("load");

        // Flush for profile 2 while profile 1 is loaded: writes
        // profile 2's payload, leaves profile 1 untouched.
        let mut flush = input();
        flush.target_profile_id = 2;
        flush.position_ms = 500_000;
        flush.duration_ms = 3_600_000;
        match repo.upsert_playback_progress(&flush, true, true).await.expect("upsert") {
            UpsertOutcome::StoredProfile(stored) => {
                assert_eq!(stored.parent_meta_id, "tt-show");
            }
            other => panic!("expected StoredProfile, got {other:?}"),
        }
        assert!(repo.snapshot().entries.is_empty(), "active profile untouched");
        assert!(store.get(&watch_progress_payload_key(1)).await.expect("read").is_none());
        let p2_text = store.get(&watch_progress_payload_key(2)).await.expect("read").expect("p2 payload");
        let p2: Stored = serde_json::from_str(&p2_text).expect("parse p2");
        assert_eq!(p2.entries.len(), 1);
        assert!(p2.dirty_progress_keys.contains(&resolved_progress_key(&p2.entries[0])));

        // Identical repeat inside the dedup window (syncing) is skipped.
        let mut repeat = flush.clone();
        repeat.position_ms = 500_000;
        assert_eq!(
            repo.upsert_playback_progress(&repeat, true, true).await.expect("upsert"),
            UpsertOutcome::SkippedDuplicate
        );

        // A fresh repository loaded as profile 2 sees the flush.
        let repo2 = WatchProgressRepository::new(
            store.clone(),
            Arc::new(ManualClock::at_epoch_ms(NOW)),
            2,
        );
        repo2.ensure_loaded().await.expect("load p2");
        let got = repo2
            .progress_for_video("tt-show:1:1", None, None, None)
            .await
            .expect("lookup")
            .expect("flushed row");
        assert_eq!(got.last_position_ms, 500_000);
    }

    // NOT execution-compared — mirrors WatchProgressModels.kt:136
    // (`normalizedCompletion` must not rewrite 94% to 100%).
    #[tokio::test]
    async fn progress_normalized_94_survives_reload() {
        let (repo, store, _clock) = sut(1);
        repo.ensure_loaded().await.expect("load");
        // 94% row: effectively completed by the 90% rule, position
        // at 94% of duration. A persist→reload cycle must keep 94%.
        let row = entry("tt-show", "tt-show:1:1", Some(1), Some(1), 3_384_000, 3_600_000, 1_000, true);
        repo.apply_external_progress(&[row]).await.expect("apply");
        let before = repo.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").expect("row");
        assert_eq!(before.last_position_ms, 3_384_000);

        let repo2 = WatchProgressRepository::new(
            store.clone(),
            Arc::new(ManualClock::at_epoch_ms(NOW)),
            1,
        );
        repo2.ensure_loaded().await.expect("reload");
        let after = repo2.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").expect("row");
        assert_eq!(after.last_position_ms, 3_384_000, "94% must not oscillate to 100%");
        assert_eq!(after.duration_ms, 3_600_000);
        assert!(after.is_completed);
    }

    // NOT execution-compared — mirrors TrackingSources.kt:41-49 as
    // modified by Q3 (persistence assertion, step 3): the effective
    // source is forced Nuvio and the stored preference value is
    // never overwritten by repository operation.
    #[tokio::test]
    async fn progress_effective_source_forced_nuvio_pref_untouched() {
        let (repo, store, _clock) = sut(1);
        // Stored preference (imported shape) + credentials-era keys.
        store
            .put("trakt_settings_payload_1", r#"{"watchProgressSource":"TRAKT"}"#)
            .await
            .expect("seed pref");
        repo.ensure_loaded().await.expect("load");
        assert_eq!(repo.active_source(), WatchProgressSource::NuvioSync);

        let mut up = input();
        up.position_ms = 500_000;
        up.duration_ms = 3_600_000;
        repo.upsert_playback_progress(&up, true, true).await.expect("upsert");
        repo.clear_progress(&["tt-show:1:1".to_string()], None).await.expect("clear");
        repo.remove_progress("tt-show", None, None).await.expect("remove");

        assert_eq!(
            store.get("trakt_settings_payload_1").await.expect("read"),
            Some(r#"{"watchProgressSource":"TRAKT"}"#.to_string()),
            "stored preference never rewritten (Q3)"
        );
        // The repository wrote only its own payload key.
        let keys = store.keys().await.expect("keys");
        assert!(keys.iter().all(|k| k == "trakt_settings_payload_1" || k == &watch_progress_payload_key(1)), "{keys:?}");
    }

    // NOT execution-compared — mirrors WatchProgressRules.kt:37-55
    // (codec corrupt → empty) + step-3 preserve/block rule.
    #[tokio::test]
    async fn progress_corrupt_payload_preserved_and_sync_blocked() {
        let (repo, store, _clock) = sut(1);
        let key = watch_progress_payload_key(1);
        store.put(&key, "{not json").await.expect("seed");
        repo.ensure_loaded().await.expect("load");
        assert!(repo.is_loaded());
        assert!(repo.snapshot().entries.is_empty());
        assert!(repo.payload_unreadable());
        assert!(repo.snapshot().payload_unreadable);
        assert_eq!(store.get(&key).await.expect("read"), Some("{not json".to_string()));

        // While unreadable, edits return an error and apply
        // nothing (Part A); the unreadable original is untouched.
        let mut up = input();
        up.position_ms = 500_000;
        up.duration_ms = 3_600_000;
        let err = repo
            .upsert_playback_progress(&up, true, false)
            .await
            .expect_err("upsert while unreadable must error");
        assert!(
            matches!(err, ProgressError::PayloadUnreadable(_)),
            "{err:?}"
        );
        assert!(repo.snapshot().entries.is_empty(), "no edit applied");
        assert!(repo
            .clear_progress(&["tt-show:1:1".to_string()], None)
            .await
            .is_err());
        assert_eq!(store.get(&key).await.expect("read"), Some("{not json".to_string()));

        // Repair + reload clears the block; edits persist again.
        store.put(&key, "{}").await.expect("repair");
        repo.clear_local_state();
        repo.ensure_loaded().await.expect("reload");
        assert!(!repo.payload_unreadable());
        repo.upsert_playback_progress(&up, true, false).await.expect("upsert");
        let raw = store.get(&key).await.expect("read").expect("payload");
        assert!(raw.contains("tt-show:1:1"), "edits persist once readable: {raw}");
    }

    #[tokio::test]
    async fn dedup_window_decision() {
        let dedup = RemoteWriteDeduplicator::with_window_ms(5_000);
        let e = entry("tt-show", "tt-show:1:1", Some(1), Some(1), 100, 3_600_000, 1_000, false);
        assert!(dedup.should_send(1, &e, 10_000));
        // Same row (fresh timestamp) inside the window: suppressed.
        let mut again = e.clone();
        again.last_updated_epoch_ms = 11_000;
        assert!(!dedup.should_send(1, &again, 11_000));
        // Different profile: sent.
        assert!(dedup.should_send(2, &e, 11_000));
        // Changed position: sent.
        let mut changed = e.clone();
        changed.last_position_ms = 200;
        assert!(dedup.should_send(1, &changed, 11_500));
        // After the window: sent (and re-recorded).
        assert!(dedup.should_send(1, &e, 20_000));
        dedup.clear();
        assert!(dedup.should_send(1, &e, 20_001));
    }

    #[tokio::test]
    async fn acknowledge_push_drops_only_fresh_enough_dirty_keys() {
        let local = entry("tt-show", "tt-show:1:1", Some(1), Some(1), 100, 3_600_000, 2_000, false);
        let key = resolved_progress_key(&local);
        let by_key = BTreeMap::from([(key.clone(), local.clone())]);
        let dirty: BTreeSet<String> = [key.clone()].into_iter().collect();
        // Pushed row older than local: dirty kept.
        let mut stale = local.clone();
        stale.last_updated_epoch_ms = 1_000;
        assert_eq!(acknowledge_successful_progress_push(&by_key, &dirty, &[stale]), dirty);
        // Pushed row at least as fresh: acknowledged.
        let mut fresh = local.clone();
        fresh.last_updated_epoch_ms = 2_000;
        assert!(acknowledge_successful_progress_push(&by_key, &dirty, &[fresh]).is_empty());
    }

    #[tokio::test]
    async fn unknown_top_level_fields_survive_progress_round_trip() {
        let (repo, store, _clock) = sut(1);
        store
            .put(
                &watch_progress_payload_key(1),
                r#"{"entries":[{"contentType":"series","parentMetaId":"tt-show","parentMetaType":"series","videoId":"tt-show:1:1","title":"Show","seasonNumber":1,"episodeNumber":1,"lastPositionMs":100,"durationMs":3600000,"lastUpdatedEpochMs":42,"futureField":true}],"futureTopField":9}"#,
            )
            .await
            .expect("seed");
        repo.ensure_loaded().await.expect("load");
        // Upsert a different episode so the seeded entry (and its
        // unknown field) round-trips untouched through persist.
        let mut up = input();
        up.video_id = "tt-show:1:2".to_string();
        up.episode_number = Some(2);
        up.position_ms = 500_000;
        up.duration_ms = 3_600_000;
        repo.upsert_playback_progress(&up, true, false).await.expect("upsert");
        let raw = store.get(&watch_progress_payload_key(1)).await.expect("read").expect("payload");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("parse");
        assert_eq!(value["futureTopField"], serde_json::json!(9));
        let row = value["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .find(|e| e["videoId"] == "tt-show:1:1")
            .expect("row");
        assert_eq!(row["futureField"], serde_json::json!(true));
    }
}
