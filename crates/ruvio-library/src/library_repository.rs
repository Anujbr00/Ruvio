//! `LibraryRepository` local core. Ports the local (non-network)
//! parts of `features/library/LibraryRepository.kt` +
//! `LibraryLocalState.kt` + `LibraryStoragePayload.kt`: payload
//! load/persist (codec semantics), save/toggle/remove, status
//! changes and the automatic-status pass. Server pull/push/delta
//! application (`applyServerItems`/`applyDeltaEvents`, push jobs)
//! is sync-phase work; pending upsert/delete keys and the delta
//! bookkeeping fields are maintained and persisted exactly as
//! Kotlin does so that phase can attach without a format change.
//!
//! Format notes (field-for-field with Kotlin):
//! - The payload key is the importer-produced
//!   `library_library_payload_<profileId>` (Q1-A: Kotlin
//!   `library_payload_<id>` under the `library_` migration prefix).
//! - Load trims the stored text; blank/absent loads as an empty
//!   payload. Items associate by `libraryItemKey` (last wins);
//!   pending upserts are filtered to loaded items, pending deletes
//!   drop upserted keys and remove their items
//!   (`completeProfileLoad`); `deltaCursorEventId` coerces to >= 0.
//! - Persist sorts items by `savedAtEpochMs` desc and re-emits
//!   unknown top-level/item fields verbatim (`extra` flatten).
//! - `save()` always overwrites `savedAtEpochMs` with the clock;
//!   the toggle path stamps `savedAtEpochMs = now`,
//!   `statusUpdatedAt = 0` and derives the status via
//!   `initialStatus`, then `withLocalStatus` materialises it.
//!
//! Unreadable-payload rule (Part A, extended to library in
//! step 5): Kotlin's codec decodes corrupt JSON to an empty
//! payload and edits then proceed over it. Ruvio diverges for
//! data safety (same rule as watched/progress): the original
//! stored bytes are preserved verbatim, mutating calls return
//! [`LibraryError::PayloadUnreadable`] and apply nothing while
//! unreadable, and the sync client refuses library pushes by
//! inspecting the persisted payload directly (so the block holds
//! after a restart, before any repository loads). Empty no-op
//! calls (no changes to apply) still succeed, mirroring the
//! watched repository's empty-batch semantics.
//!
//! Mutation order mirrors the other repositories: update
//! in-memory → publish snapshot → persist payload. Public
//! mutators take the current [`LibraryProfileToken`]; a stale
//! token (profile switched / state cleared since capture) makes
//! the call a `StaleToken` error. Capture a token via
//! [`LibraryRepository::token`] after
//! [`LibraryRepository::ensure_loaded`].
//!
//! Tracking-provider routing (`toggleSaved`/`isSaved` via an
//! active provider, membership apply) is not ported: the
//! effective source is always the local library (Q3-A). Addon
//! library events are shell concerns and stay with the shell.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use ruvio_config::Clock;
use ruvio_models::{
    LibraryItem, LibrarySection, LibraryStatusChange, LibrarySyncKey, StoredLibraryPayload,
    WatchProgressEntry, WatchedItem,
};
use ruvio_storage::{KeyValueStore, StoreError};

use crate::display::local_library_status_sections;
use crate::library_rules::{initial_status, library_item_key, library_status_changes, with_local_status};

/// Kotlin `LIBRARY_SNAPSHOT_VERSION` (LibraryLocalState.kt).
pub const LIBRARY_SNAPSHOT_VERSION: i64 = 1;

/// Errors returned by the repository's async operations.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("stale profile token")]
    StaleToken,
    /// The stored payload is unreadable (corrupt JSON): the edit
    /// is refused and nothing was applied or persisted, so the
    /// original stored value survives verbatim. Carries the
    /// payload key.
    #[error("stored payload unreadable, edit refused: {0}")]
    PayloadUnreadable(String),
}

pub type LibraryResult<T> = Result<T, LibraryError>;

/// Profile identity + generation guard (design §3). Bump on reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryProfileToken {
    pub profile_id: i64,
    pub generation: u64,
}

/// Importer-aligned payload key (Q1-A): Kotlin key
/// `library_payload_<profileId>` under the `library_` migration prefix.
pub fn library_payload_key(profile_id: i64) -> String {
    format!("library_library_payload_{profile_id}")
}

/// Published snapshot (Kotlin `LibraryLocalSnapshot` as projected
/// by `publish()`: items sorted by `savedAtEpochMs` desc, grouped
/// into local status sections).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LibraryLocalSnapshot {
    pub items: Vec<LibraryItem>,
    pub sections: Vec<LibrarySection>,
    pub is_loaded: bool,
    /// Stored payload could not be decoded at load: the original
    /// value is preserved, edits are refused, and library sync
    /// pushes are blocked until it is readable again.
    pub payload_unreadable: bool,
    pub pending_upsert_keys: Vec<LibrarySyncKey>,
    pub pending_delete_keys: Vec<LibrarySyncKey>,
    pub delta_cursor_event_id: i64,
    pub delta_initialized: bool,
    pub snapshot_version: i64,
}

impl LibraryLocalSnapshot {
    /// Kotlin `hasPendingPush`.
    pub fn has_pending_push(&self) -> bool {
        !self.pending_upsert_keys.is_empty() || !self.pending_delete_keys.is_empty()
    }

    /// Kotlin `needsSnapshot`:
    /// `!deltaInitialized || snapshotVersion < LIBRARY_SNAPSHOT_VERSION`.
    pub fn needs_snapshot(&self) -> bool {
        !self.delta_initialized || self.snapshot_version < LIBRARY_SNAPSHOT_VERSION
    }
}

struct Inner {
    profile_id: i64,
    generation: u64,
    has_loaded: bool,
    /// Items by library key (`{type.lower.trim()}:{id.trim()}`).
    items: BTreeMap<String, LibraryItem>,
    pending_upsert: BTreeMap<String, LibrarySyncKey>,
    pending_delete: BTreeMap<String, LibrarySyncKey>,
    delta_cursor_event_id: i64,
    delta_initialized: bool,
    snapshot_version: i64,
    /// Unknown top-level payload fields, re-emitted verbatim on
    /// persist (forward-compat; mirrors modelling `extra`).
    payload_extra: BTreeMap<String, serde_json::Value>,
    /// Stored payload undecodable at load (see module doc).
    payload_unreadable: bool,
    published: LibraryLocalSnapshot,
}

impl Inner {
    fn new(profile_id: i64) -> Self {
        Self {
            profile_id,
            generation: 0,
            has_loaded: false,
            items: BTreeMap::new(),
            pending_upsert: BTreeMap::new(),
            pending_delete: BTreeMap::new(),
            delta_cursor_event_id: 0,
            delta_initialized: false,
            snapshot_version: 0,
            payload_extra: BTreeMap::new(),
            payload_unreadable: false,
            published: LibraryLocalSnapshot::default(),
        }
    }

    fn reset(&mut self) {
        self.items.clear();
        self.pending_upsert.clear();
        self.pending_delete.clear();
        self.delta_cursor_event_id = 0;
        self.delta_initialized = false;
        self.snapshot_version = 0;
        self.payload_extra.clear();
        self.payload_unreadable = false;
        self.published = LibraryLocalSnapshot::default();
    }

    /// Items sorted by `savedAtEpochMs` desc (Kotlin codec encode
    /// order; `sortedByDescending` is stable, `Vec::sort_by` too).
    /// Map iteration order (key-sorted) breaks ties.
    fn sorted_items(&self) -> Vec<LibraryItem> {
        let mut items: Vec<LibraryItem> = self.items.values().cloned().collect();
        items.sort_by(|a, b| b.saved_at_epoch_ms.cmp(&a.saved_at_epoch_ms));
        items
    }
}

fn publish(inner: &mut Inner) {
    let items = inner.sorted_items();
    inner.published = LibraryLocalSnapshot {
        sections: local_library_status_sections(&items),
        items,
        is_loaded: inner.has_loaded,
        payload_unreadable: inner.payload_unreadable,
        pending_upsert_keys: inner.pending_upsert.values().cloned().collect(),
        pending_delete_keys: inner.pending_delete.values().cloned().collect(),
        delta_cursor_event_id: inner.delta_cursor_event_id,
        delta_initialized: inner.delta_initialized,
        snapshot_version: inner.snapshot_version,
    };
}

fn build_payload(inner: &Inner) -> StoredLibraryPayload {
    StoredLibraryPayload {
        items: inner.sorted_items(),
        delta_cursor_event_id: inner.delta_cursor_event_id,
        delta_initialized: inner.delta_initialized,
        pending_upsert_keys: inner.pending_upsert.values().cloned().collect(),
        pending_delete_keys: inner.pending_delete.values().cloned().collect(),
        snapshot_version: inner.snapshot_version,
        extra: inner.payload_extra.clone(),
    }
}

/// Local-core library repository (see module doc).
pub struct LibraryRepository {
    store: Arc<dyn KeyValueStore>,
    clock: Arc<dyn Clock>,
    state: RwLock<Inner>,
    persist_lock: tokio::sync::Mutex<()>,
}

impl LibraryRepository {
    pub fn new(store: Arc<dyn KeyValueStore>, clock: Arc<dyn Clock>, profile_id: i64) -> Self {
        Self {
            store,
            clock,
            state: RwLock::new(Inner::new(profile_id)),
            persist_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn profile_id(&self) -> i64 {
        self.state.read().unwrap().profile_id
    }

    /// Current guard token; capture after `ensure_loaded`.
    pub fn token(&self) -> LibraryProfileToken {
        let inner = self.state.read().unwrap();
        LibraryProfileToken {
            profile_id: inner.profile_id,
            generation: inner.generation,
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.state.read().unwrap().has_loaded
    }

    /// Whether the stored payload could not be decoded at load:
    /// original value preserved, edits refused with
    /// [`LibraryError::PayloadUnreadable`], sync pushes blocked.
    /// Clears when a reload finds a readable payload.
    pub fn payload_unreadable(&self) -> bool {
        self.state.read().unwrap().payload_unreadable
    }

    /// Current published snapshot (post-load). Before load: empty.
    pub fn snapshot(&self) -> LibraryLocalSnapshot {
        self.state.read().unwrap().published.clone()
    }

    /// Library keys of all saved items (Kotlin `keys()`).
    pub fn keys(&self) -> BTreeSet<String> {
        self.state.read().unwrap().items.keys().cloned().collect()
    }

    /// Kotlin `contains(id, type)`; before load always false.
    pub fn is_saved(&self, id: &str, media_type: Option<&str>) -> bool {
        let inner = self.state.read().unwrap();
        if !inner.has_loaded {
            return false;
        }
        match media_type {
            Some(media_type) => inner.items.contains_key(&library_item_key(id, media_type)),
            None => inner.items.values().any(|item| item.id == id),
        }
    }

    /// Kotlin `find(id, type)`.
    pub fn find(&self, id: &str, media_type: &str) -> Option<LibraryItem> {
        let inner = self.state.read().unwrap();
        if !inner.has_loaded {
            return None;
        }
        inner.items.get(&library_item_key(id, media_type)).cloned()
    }

    /// Kotlin `findById(id)` (any type).
    pub fn find_by_id(&self, id: &str) -> Option<LibraryItem> {
        let inner = self.state.read().unwrap();
        if !inner.has_loaded {
            return None;
        }
        inner.items.values().find(|item| item.id == id).cloned()
    }

    /// Load the current profile's payload once (idempotent).
    pub async fn ensure_loaded(&self) -> LibraryResult<()> {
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
    pub async fn on_profile_changed(&self, profile_id: i64) -> LibraryResult<LibraryProfileToken> {
        {
            let inner = self.state.read().unwrap();
            if inner.profile_id == profile_id && inner.has_loaded {
                return Ok(LibraryProfileToken {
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

    async fn load_from_disk(&self, profile_id: i64) -> LibraryResult<()> {
        let key = library_payload_key(profile_id);
        let mut payload_unreadable = false;
        let stored: Option<StoredLibraryPayload> = match self.store.get(&key).await? {
            None => None,
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    match serde_json::from_str::<StoredLibraryPayload>(trimmed) {
                        Ok(payload) => Some(payload),
                        Err(error) => {
                            // Kotlin codec (`LibraryStoragePayload.kt`):
                            // decode failure yields an empty payload.
                            // Ruvio preserves the original value and
                            // refuses edits while unreadable (module-doc
                            // divergence, Part A extension).
                            tracing::warn!(error = %error, "corrupt library payload; starting empty, stored value preserved, sync blocked");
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
            // `completeProfileLoad` filtering (LibraryLocalState.kt):
            // items associate by key (later rows win), pending
            // upserts keep only keys with a loaded item, pending
            // deletes drop upserted keys and remove their items.
            for item in payload.items {
                let key = library_item_key(&item.id, &item.media_type);
                inner.items.insert(key, item);
            }
            inner.delta_cursor_event_id = payload.delta_cursor_event_id.max(0);
            inner.delta_initialized = payload.delta_initialized;
            inner.snapshot_version = payload.snapshot_version;
            for sync_key in &payload.pending_upsert_keys {
                let key = library_item_key(&sync_key.content_id, &sync_key.content_type);
                if inner.items.contains_key(&key) {
                    inner.pending_upsert.insert(key, sync_key.clone());
                }
            }
            for sync_key in &payload.pending_delete_keys {
                let key = library_item_key(&sync_key.content_id, &sync_key.content_type);
                if !inner.pending_upsert.contains_key(&key) {
                    inner.pending_delete.insert(key.clone(), sync_key.clone());
                }
            }
            let delete_keys: Vec<String> = inner.pending_delete.keys().cloned().collect();
            for key in delete_keys {
                inner.items.remove(&key);
            }
            inner.payload_extra = payload.extra.clone();
        }
        publish(&mut inner);
        Ok(())
    }

    /// Refuse edits while the stored payload is unreadable
    /// (Part A extension): mutating calls surface
    /// [`LibraryError::PayloadUnreadable`] and apply nothing, so
    /// an edit never appears to succeed over preserved bytes.
    fn ensure_writable(&self) -> LibraryResult<()> {
        let inner = self.state.read().unwrap();
        if inner.payload_unreadable {
            return Err(LibraryError::PayloadUnreadable(library_payload_key(
                inner.profile_id,
            )));
        }
        Ok(())
    }

    async fn persist(&self) -> LibraryResult<()> {
        let _guard = self.persist_lock.lock().await;
        {
            let inner = self.state.read().unwrap();
            if inner.payload_unreadable {
                // Backstop: never overwrite an unreadable stored
                // payload with in-memory state. Mutators guard at
                // entry (`ensure_writable`); this keeps any other
                // persist path honest too.
                return Err(LibraryError::PayloadUnreadable(library_payload_key(
                    inner.profile_id,
                )));
            }
        }
        let (key, text) = {
            let inner = self.state.read().unwrap();
            let payload = build_payload(&inner);
            (
                library_payload_key(inner.profile_id),
                serde_json::to_string(&payload).map_err(StoreError::Serde)?,
            )
        };
        self.store.put(&key, &text).await?;
        Ok(())
    }

    async fn check_token(&self, token: &LibraryProfileToken) -> LibraryResult<()> {
        self.ensure_loaded().await?;
        let inner = self.state.read().unwrap();
        if token.profile_id != inner.profile_id || token.generation != inner.generation {
            return Err(LibraryError::StaleToken);
        }
        Ok(())
    }

    /// Kotlin `save(item)`: stamps `savedAtEpochMs = now`,
    /// upserts with `withLocalStatus` against the existing row,
    /// marks the key pending-upsert (clearing any pending
    /// delete), persists. Push is sync-phase work.
    pub async fn save(&self, token: &LibraryProfileToken, item: &LibraryItem) -> LibraryResult<()> {
        self.check_token(token).await?;
        self.ensure_writable()?;
        let mut stamped = item.clone();
        stamped.saved_at_epoch_ms = self.clock.now_epoch_ms();
        {
            let mut inner = self.state.write().unwrap();
            let key = library_item_key(&stamped.id, &stamped.media_type);
            let merged = with_local_status(&stamped, inner.items.get(&key));
            inner.pending_upsert.insert(key.clone(), stamped.to_library_sync_key());
            inner.pending_delete.remove(&key);
            inner.items.insert(key, merged);
            publish(&mut inner);
        }
        self.persist().await
    }

    /// Kotlin local `toggleSaved` core (`toggleLocalSavedInternal`):
    /// stamps `savedAtEpochMs = now`, `statusUpdatedAt = 0`, status
    /// := `initialStatus` over the caller's progress/watched
    /// snapshots. Already-saved keys are removed (pending delete
    /// queued from the stored row); new keys are inserted through
    /// `withLocalStatus`. Returns whether the item is saved after
    /// the toggle.
    pub async fn toggle_saved(
        &self,
        token: &LibraryProfileToken,
        item: &LibraryItem,
        progress: &[WatchProgressEntry],
        watched: &[WatchedItem],
        fully_watched_series_keys: &BTreeSet<String>,
    ) -> LibraryResult<bool> {
        self.check_token(token).await?;
        self.ensure_writable()?;
        let mut stamped = item.clone();
        stamped.saved_at_epoch_ms = self.clock.now_epoch_ms();
        stamped.status_updated_at_epoch_ms = 0;
        stamped.status = Some(initial_status(
            &stamped,
            progress,
            watched,
            fully_watched_series_keys,
        ));
        let is_saved = {
            let mut inner = self.state.write().unwrap();
            let key = library_item_key(&stamped.id, &stamped.media_type);
            let is_saved = if let Some(removed) = inner.items.remove(&key) {
                inner.pending_upsert.remove(&key);
                inner.pending_delete.insert(key.clone(), removed.to_library_sync_key());
                false
            } else {
                let merged = with_local_status(&stamped, None);
                inner.pending_upsert.insert(key.clone(), stamped.to_library_sync_key());
                inner.pending_delete.remove(&key);
                inner.items.insert(key, merged);
                true
            };
            publish(&mut inner);
            is_saved
        };
        self.persist().await?;
        Ok(is_saved)
    }

    /// Kotlin `remove(id)`: deletes the id across all types.
    /// Returns the number of removed rows; persists only when
    /// at least one row was removed.
    pub async fn remove_by_id(&self, token: &LibraryProfileToken, id: &str) -> LibraryResult<usize> {
        self.check_token(token).await?;
        self.ensure_writable()?;
        let affected = {
            let mut inner = self.state.write().unwrap();
            let keys: Vec<String> = inner
                .items
                .iter()
                .filter(|(_, item)| item.id == id)
                .map(|(key, _)| key.clone())
                .collect();
            for key in &keys {
                if let Some(removed) = inner.items.remove(key) {
                    inner.pending_upsert.remove(key);
                    inner.pending_delete.insert(key.clone(), removed.to_library_sync_key());
                }
            }
            publish(&mut inner);
            keys.len()
        };
        if affected > 0 {
            self.persist().await?;
        }
        Ok(affected)
    }

    /// Kotlin `remove(id, type)`: deletes only that key. Returns
    /// the number of removed rows (0 or 1); persists only on
    /// removal.
    pub async fn remove(
        &self,
        token: &LibraryProfileToken,
        id: &str,
        media_type: &str,
    ) -> LibraryResult<usize> {
        self.check_token(token).await?;
        self.ensure_writable()?;
        let affected = {
            let mut inner = self.state.write().unwrap();
            let key = library_item_key(id, media_type);
            let affected = if let Some(removed) = inner.items.remove(&key) {
                inner.pending_upsert.remove(&key);
                inner.pending_delete.insert(key, removed.to_library_sync_key());
                1
            } else {
                0
            };
            if affected > 0 {
                publish(&mut inner);
            }
            affected
        };
        if affected > 0 {
            self.persist().await?;
        }
        Ok(affected)
    }

    /// Kotlin `applyStatusChanges` / `LibraryLocalState.setStatuses`:
    /// a change applies only when the item exists, the status
    /// differs, and `change.statusUpdatedAt` is strictly newer
    /// than the stored stamp. Applied rows join the pending
    /// upserts. Returns the number of affected rows.
    pub async fn apply_status_changes(
        &self,
        token: &LibraryProfileToken,
        changes: &[LibraryStatusChange],
    ) -> LibraryResult<usize> {
        self.check_token(token).await?;
        if changes.is_empty() {
            return Ok(0);
        }
        self.ensure_writable()?;
        let affected = {
            let mut inner = self.state.write().unwrap();
            let mut affected = 0;
            for change in changes {
                let key = library_item_key(&change.content_id, &change.content_type);
                let Some(existing) = inner.items.get(&key).cloned() else {
                    continue;
                };
                if existing.status == Some(change.status)
                    || change.status_updated_at_epoch_ms <= existing.status_updated_at_epoch_ms
                {
                    continue;
                }
                let mut updated = existing.clone();
                updated.status = Some(change.status);
                updated.status_updated_at_epoch_ms = change.status_updated_at_epoch_ms;
                inner.items.insert(key.clone(), updated);
                inner.pending_upsert.insert(key, existing.to_library_sync_key());
                affected += 1;
            }
            if affected > 0 {
                publish(&mut inner);
            }
            affected
        };
        if affected > 0 {
            self.persist().await?;
        }
        Ok(affected)
    }

    /// Kotlin `applyAutomaticStatusChanges(token, changes)`:
    /// token-guarded status application (see
    /// [`Self::apply_status_changes`]).
    pub async fn apply_automatic_status_changes(
        &self,
        token: &LibraryProfileToken,
        changes: &[LibraryStatusChange],
    ) -> LibraryResult<usize> {
        self.apply_status_changes(token, changes).await
    }

    /// One automatic-status pass (design §4.4): computes
    /// `LibraryStatusRules.changes` over the currently loaded
    /// items and the caller's progress/watched snapshots, then
    /// applies them token-guarded. Kotlin debounces this over
    /// combined flows (1500 ms); the shell drives cadence here.
    /// Returns the number of affected rows. With no changes this
    /// is a no-op (even while the payload is unreadable — there
    /// is nothing to edit); when changes exist the unreadable
    /// guard in [`Self::apply_status_changes`] refuses them.
    pub async fn run_status_automation_once(
        &self,
        token: &LibraryProfileToken,
        progress: &[WatchProgressEntry],
        watched: &[WatchedItem],
        fully_watched_series_keys: &BTreeSet<String>,
    ) -> LibraryResult<usize> {
        self.check_token(token).await?;
        let items: Vec<LibraryItem> = {
            let inner = self.state.read().unwrap();
            inner.items.values().cloned().collect()
        };
        let changes = library_status_changes(items.as_slice(), progress, watched, fully_watched_series_keys);
        if changes.is_empty() {
            return Ok(0);
        }
        self.apply_status_changes(token, &changes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_config::ManualClock;
    use ruvio_models::TrackingListStatus;
    use ruvio_storage::MemoryStore;
    use serde_json::json;

    fn sut(clock_ms: i64) -> (LibraryRepository, Arc<MemoryStore>, Arc<ManualClock>) {
        let store = Arc::new(MemoryStore::new());
        let clock = Arc::new(ManualClock::at_epoch_ms(clock_ms));
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let repo = LibraryRepository::new(store.clone(), clock_dyn, 1);
        (repo, store, clock)
    }

    async fn loaded_token(repo: &LibraryRepository) -> LibraryProfileToken {
        repo.ensure_loaded().await.expect("load");
        repo.token()
    }

    fn litem(id: &str, media_type: &str) -> LibraryItem {
        LibraryItem {
            id: id.to_string(),
            media_type: media_type.to_string(),
            name: id.to_string(),
            ..Default::default()
        }
    }

    fn progress(parent: &str, position_ms: i64, last_updated: i64, completed: bool) -> WatchProgressEntry {
        WatchProgressEntry {
            content_type: "series".to_string(),
            parent_meta_id: parent.to_string(),
            parent_meta_type: "series".to_string(),
            video_id: format!("{parent}:1:1"),
            title: parent.to_string(),
            last_position_ms: position_ms,
            duration_ms: 3_600_000,
            last_updated_epoch_ms: last_updated,
            is_completed: completed,
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors LibraryRepository.save /
    // toggleLocalSavedInternal / remove + codec encode order.
    #[tokio::test]
    async fn save_toggle_remove_and_pending_keys() {
        let (repo, store, clock) = sut(10_000);
        let token = loaded_token(&repo).await;

        let a = litem("tt-a", "movie");
        let b = litem("tt-b", "series");
        repo.save(&token, &a).await.expect("save a");
        clock.set_epoch_ms(20_000);
        repo.save(&token, &b).await.expect("save b");

        let snap = repo.snapshot();
        assert!(snap.is_loaded && !snap.payload_unreadable);
        assert_eq!(snap.items.len(), 2);
        assert_eq!(snap.items[0].id, "tt-b", "published sorted by savedAt desc");
        assert_eq!(snap.items[0].saved_at_epoch_ms, 20_000, "save stamps now");
        assert_eq!(snap.items[1].saved_at_epoch_ms, 10_000);
        assert!(snap.has_pending_push());
        assert_eq!(snap.pending_upsert_keys.len(), 2);
        assert!(snap.pending_delete_keys.is_empty());
        assert!(repo.is_saved("tt-a", Some("movie")));
        assert!(repo.is_saved("tt-a", None), "id-only lookup across types");
        assert!(!repo.is_saved("tt-a", Some("series")));
        assert_eq!(repo.find("tt-b", "series").expect("b").name, "tt-b");
        assert!(repo.keys().contains("movie:tt-a"));

        // Persisted payload: items sorted desc, status materialised
        // (status=None + stamp 0 -> effective PLAN_TO_WATCH at savedAt).
        let raw = store.get(&library_payload_key(1)).await.unwrap().expect("payload");
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["items"][0]["id"], json!("tt-b"));
        assert_eq!(value["items"][0]["status"], json!("plantowatch"));
        assert_eq!(value["items"][0]["statusUpdatedAt"], json!(20_000));

        // Toggle off: pending upsert drops, pending delete queues.
        let saved = repo
            .toggle_saved(&token, &a, &[], &[], &BTreeSet::new())
            .await
            .expect("toggle off");
        assert!(!saved);
        assert!(!repo.is_saved("tt-a", Some("movie")));
        let snap = repo.snapshot();
        assert!(!snap.pending_upsert_keys.iter().any(|k| k.content_id == "tt-a"));
        assert!(snap.pending_delete_keys.iter().any(|k| k.content_id == "tt-a"));

        // Toggle back on: pending delete clears; re-save by id.
        let saved = repo
            .toggle_saved(&token, &a, &[], &[], &BTreeSet::new())
            .await
            .expect("toggle on");
        assert!(saved);
        let snap = repo.snapshot();
        assert!(!snap.pending_delete_keys.iter().any(|k| k.content_id == "tt-a"));
        assert!(snap.pending_upsert_keys.iter().any(|k| k.content_id == "tt-a"));

        // remove(id, type) misses on wrong type; removeById hits.
        assert_eq!(repo.remove(&token, "tt-b", "movie").await.expect("remove miss"), 0);
        assert_eq!(repo.remove(&token, "tt-b", "series").await.expect("remove hit"), 1);
        assert!(!repo.is_saved("tt-b", Some("series")));
        assert_eq!(repo.remove_by_id(&token, "tt-a").await.expect("removeById"), 1);
        assert!(repo.snapshot().items.is_empty());

        // Restart: deletions + pending deletes survive.
        let repo2 = LibraryRepository::new(store.clone(), Arc::new(ManualClock::at_epoch_ms(30_000)), 1);
        repo2.ensure_loaded().await.expect("reload");
        assert!(repo2.snapshot().items.is_empty());
        assert_eq!(repo2.snapshot().pending_delete_keys.len(), 2);
    }

    // NOT execution-compared — mirrors `withLocalStatus` branches via save().
    #[tokio::test]
    async fn save_inherits_status_and_materialises_zero_stamp() {
        let (repo, _store, _clock) = sut(7_000);
        let token = loaded_token(&repo).await;

        let mut item = litem("tt-m", "movie");
        item.status = Some(TrackingListStatus::Completed);
        repo.save(&token, &item).await.expect("save completed stamp0");
        let stored = repo.find("tt-m", "movie").expect("stored");
        assert_eq!(stored.status, Some(TrackingListStatus::Completed));
        assert_eq!(stored.status_updated_at_epoch_ms, 7_000, "zero stamp materialises at savedAt");

        // Status-less re-save inherits the stored status + stamp.
        let mut item2 = litem("tt-m", "movie");
        item2.name = "Renamed".to_string();
        repo.save(&token, &item2).await.expect("save statusless");
        let stored = repo.find("tt-m", "movie").expect("stored2");
        assert_eq!(stored.name, "Renamed");
        assert_eq!(stored.status, Some(TrackingListStatus::Completed));
        assert_eq!(stored.status_updated_at_epoch_ms, 7_000, "inherited stamp kept");
    }

    // NOT execution-compared — mirrors `completeProfileLoad` filtering.
    #[tokio::test]
    async fn load_filters_pending_keys_like_complete_profile_load() {
        let (repo, store, _clock) = sut(1_000);
        let payload = json!({
            "items": [
                {"id": "tt-a", "type": "series", "name": "A", "savedAtEpochMs": 300, "status": "watching", "statusUpdatedAt": 300},
                {"id": "tt-b", "type": "movie", "name": "B", "savedAtEpochMs": 200, "status": "plantowatch", "statusUpdatedAt": 200},
                {"id": "tt-c", "type": "movie", "name": "C", "savedAtEpochMs": 100, "status": "plantowatch", "statusUpdatedAt": 100}
            ],
            "deltaCursorEventId": -5,
            "deltaInitialized": true,
            "pendingUpsertKeys": [
                {"content_id": "tt-a", "content_type": "series"},
                {"content_id": "tt-c", "content_type": "movie"},
                {"content_id": "tt-ghost", "content_type": "movie"}
            ],
            "pendingDeleteKeys": [
                {"content_id": "tt-b", "content_type": "movie"},
                {"content_id": "tt-c", "content_type": "movie"}
            ],
            "snapshotVersion": 1
        });
        store
            .put(&library_payload_key(1), &payload.to_string())
            .await
            .unwrap();
        repo.ensure_loaded().await.expect("load");

        let snap = repo.snapshot();
        assert_eq!(snap.delta_cursor_event_id, 0, "cursor coerced to >= 0");
        assert!(snap.delta_initialized);
        assert_eq!(snap.snapshot_version, 1);
        assert!(!snap.needs_snapshot());
        let ids: Vec<&str> = snap.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["tt-a", "tt-c"], "pending-delete item removed on load; upsert overlap wins");
        assert!(!repo.is_saved("tt-b", Some("movie")));
        let mut upserts: Vec<&str> = snap.pending_upsert_keys.iter().map(|k| k.content_id.as_str()).collect();
        upserts.sort_unstable();
        assert_eq!(upserts, ["tt-a", "tt-c"], "ghost upsert filtered to loaded items");
        let deletes: Vec<&str> = snap.pending_delete_keys.iter().map(|k| k.content_id.as_str()).collect();
        assert_eq!(deletes, ["tt-b"], "upserted key dropped from deletes");
    }

    // NOT execution-compared — mirrors toggle initialStatus derivation.
    #[tokio::test]
    async fn toggle_derives_initial_status() {
        let (repo, _store, _clock) = sut(50_000);
        let token = loaded_token(&repo).await;

        // Series with in-progress episode -> WATCHING.
        let in_progress = vec![progress("tt-show", 600_000, 40_000, false)];
        assert!(repo
            .toggle_saved(&token, &litem("tt-show", "series"), &in_progress, &[], &BTreeSet::new())
            .await
            .expect("toggle show"));
        let stored = repo.find("tt-show", "series").expect("show");
        assert_eq!(stored.status, Some(TrackingListStatus::Watching));
        assert_eq!(stored.status_updated_at_epoch_ms, 50_000, "materialised at savedAt");

        // Fully-watched series -> COMPLETED.
        let fully = BTreeSet::from(["series:tt-done:-1:-1".to_string()]);
        let done_progress = vec![progress("tt-done", 3_600_000, 41_000, true)];
        assert!(repo
            .toggle_saved(&token, &litem("tt-done", "series"), &done_progress, &[], &fully)
            .await
            .expect("toggle done"));
        assert_eq!(
            repo.find("tt-done", "series").expect("done").status,
            Some(TrackingListStatus::Completed)
        );

        // Movie with no activity -> PLAN_TO_WATCH default.
        assert!(repo
            .toggle_saved(&token, &litem("tt-movie", "movie"), &[], &[], &BTreeSet::new())
            .await
            .expect("toggle movie"));
        assert_eq!(
            repo.find("tt-movie", "movie").expect("movie").status,
            Some(TrackingListStatus::PlanToWatch)
        );
    }

    // NOT execution-compared — ★ statusUpdatedAt + 1ms tie-break
    // (LibraryStatusRules.change): activity exactly at the stored
    // stamp, WATCHING -> COMPLETED, stamps lastActivity + 1.
    #[tokio::test]
    async fn status_automation_tie_break_stamps_plus_one_ms() {
        let (repo, _store, _clock) = sut(9_000);
        let token = loaded_token(&repo).await;

        let mut show = litem("tt-show", "series");
        show.status = Some(TrackingListStatus::Watching);
        show.status_updated_at_epoch_ms = 5_000;
        repo.save(&token, &show).await.expect("save show");

        let mut planned = litem("tt-planned", "series");
        planned.status = Some(TrackingListStatus::PlanToWatch);
        planned.status_updated_at_epoch_ms = 5_000;
        repo.save(&token, &planned).await.expect("save planned");

        // Both series fully watched; completion activity lands
        // exactly on the stored status stamps (5_000).
        let fully = BTreeSet::from([
            "series:tt-show:-1:-1".to_string(),
            "series:tt-planned:-1:-1".to_string(),
        ]);
        let progress = vec![
            progress("tt-show", 3_600_000, 5_000, true),
            progress("tt-planned", 3_600_000, 5_000, true),
        ];
        let affected = repo
            .run_status_automation_once(&token, &progress, &[], &fully)
            .await
            .expect("automation");
        assert_eq!(affected, 1, "only the WATCHING row takes the +1ms tie-break");

        let show = repo.find("tt-show", "series").expect("show");
        assert_eq!(show.status, Some(TrackingListStatus::Completed));
        assert_eq!(show.status_updated_at_epoch_ms, 5_001, "tie-break stamps activity + 1ms");

        let planned = repo.find("tt-planned", "series").expect("planned");
        assert_eq!(planned.status, Some(TrackingListStatus::PlanToWatch), "tie-break requires WATCHING");
        assert_eq!(planned.status_updated_at_epoch_ms, 5_000);
    }

    // NOT execution-compared — mirrors LibraryStatusRules.change
    // branches through run_status_automation_once.
    #[tokio::test]
    async fn status_automation_rules() {
        let (repo, _store, _clock) = sut(10_000);
        let token = loaded_token(&repo).await;

        let seed = |id: &str, media_type: &str, status: TrackingListStatus, stamp: i64| {
            let mut item = litem(id, media_type);
            item.status = Some(status);
            item.status_updated_at_epoch_ms = stamp;
            item
        };
        // A: series, in-progress newer than stamp -> WATCHING @ activity.
        repo.save(&token, &seed("tt-a", "series", TrackingListStatus::PlanToWatch, 100))
            .await
            .expect("seed a");
        // B: series, activity older than stamp -> no change.
        repo.save(&token, &seed("tt-b", "series", TrackingListStatus::Watching, 300))
            .await
            .expect("seed b");
        // C: series already WATCHING, newer activity -> target == current.
        repo.save(&token, &seed("tt-c", "series", TrackingListStatus::Watching, 100))
            .await
            .expect("seed c");
        // D: movie played after completion -> no target.
        repo.save(&token, &seed("tt-d", "movie", TrackingListStatus::PlanToWatch, 100))
            .await
            .expect("seed d");
        // E: ineligible type -> never changes.
        repo.save(&token, &seed("tt-e", "person", TrackingListStatus::PlanToWatch, 100))
            .await
            .expect("seed e");
        // F: movie watched newer than stamp -> COMPLETED @ activity.
        repo.save(&token, &seed("tt-f", "movie", TrackingListStatus::PlanToWatch, 100))
            .await
            .expect("seed f");

        let mut entries = vec![
            progress("tt-a", 600_000, 200, false),
            progress("tt-b", 600_000, 200, false),
            progress("tt-c", 600_000, 200, false),
            progress("tt-d", 3_600_000, 400, true),
            progress("tt-e", 3_600_000, 999, true),
        ];
        // Same videoId for tt-d's second row would collide in real
        // stores; rules group by parentMetaId, so two rows are fine.
        let mut played_after = progress("tt-d", 600_000, 500, false);
        played_after.video_id = "tt-d:alt".to_string();
        entries.push(played_after);
        let watched = vec![WatchedItem {
            id: "tt-f".to_string(),
            media_type: "movie".to_string(),
            name: "F".to_string(),
            marked_at_epoch_ms: 600,
            ..Default::default()
        }];

        let affected = repo
            .run_status_automation_once(&token, &entries, &watched, &BTreeSet::new())
            .await
            .expect("automation");
        assert_eq!(affected, 2, "only A and F change");

        let a = repo.find("tt-a", "series").expect("a");
        assert_eq!(a.status, Some(TrackingListStatus::Watching));
        assert_eq!(a.status_updated_at_epoch_ms, 200);
        assert!(repo.snapshot().pending_upsert_keys.iter().any(|k| k.content_id == "tt-a"));

        let b = repo.find("tt-b", "series").expect("b");
        assert_eq!(b.status, Some(TrackingListStatus::Watching));
        assert_eq!(b.status_updated_at_epoch_ms, 300, "stale activity ignored");

        let c = repo.find("tt-c", "series").expect("c");
        assert_eq!(c.status_updated_at_epoch_ms, 100, "target == current: untouched");

        let d = repo.find("tt-d", "movie").expect("d");
        assert_eq!(d.status, Some(TrackingListStatus::PlanToWatch), "played newer than completed");

        let e = repo.find("tt-e", "person").expect("e");
        assert_eq!(e.status, Some(TrackingListStatus::PlanToWatch), "ineligible type");

        let f = repo.find("tt-f", "movie").expect("f");
        assert_eq!(f.status, Some(TrackingListStatus::Completed));
        assert_eq!(f.status_updated_at_epoch_ms, 600);

        // Second pass: no further changes (idempotent).
        assert_eq!(
            repo.run_status_automation_once(&token, &entries, &watched, &BTreeSet::new())
                .await
                .expect("automation 2"),
            0
        );
    }

    // NOT execution-compared — setStatuses guards (stale token,
    // non-newer stamp, same status) via apply_status_changes.
    #[tokio::test]
    async fn apply_status_changes_guards() {
        let (repo, _store, _clock) = sut(1_000);
        let token = loaded_token(&repo).await;
        let mut item = litem("tt-m", "movie");
        item.status = Some(TrackingListStatus::PlanToWatch);
        item.status_updated_at_epoch_ms = 500;
        repo.save(&token, &item).await.expect("seed");

        let change = |status: TrackingListStatus, stamp: i64| LibraryStatusChange {
            content_id: "tt-m".to_string(),
            content_type: "movie".to_string(),
            status,
            status_updated_at_epoch_ms: stamp,
        };
        // Same status -> ignored even with newer stamp.
        assert_eq!(
            repo.apply_status_changes(&token, &[change(TrackingListStatus::PlanToWatch, 900)])
                .await
                .expect("same status"),
            0
        );
        // Not strictly newer -> ignored.
        assert_eq!(
            repo.apply_status_changes(&token, &[change(TrackingListStatus::Completed, 500)])
                .await
                .expect("equal stamp"),
            0
        );
        // Newer + different -> applied once.
        assert_eq!(
            repo.apply_automatic_status_changes(&token, &[change(TrackingListStatus::Completed, 501)])
                .await
                .expect("apply"),
            1
        );
        let stored = repo.find("tt-m", "movie").expect("stored");
        assert_eq!(stored.status, Some(TrackingListStatus::Completed));
        assert_eq!(stored.status_updated_at_epoch_ms, 501);

        // Stale token (state cleared after capture) -> refused.
        let stale = repo.token();
        repo.clear_local_state();
        repo.ensure_loaded().await.expect("reload");
        let err = repo
            .apply_status_changes(&stale, &[change(TrackingListStatus::Watching, 9_999)])
            .await
            .unwrap_err();
        assert!(matches!(err, LibraryError::StaleToken), "{err:?}");
        let err = repo.run_status_automation_once(&stale, &[], &[], &BTreeSet::new()).await.unwrap_err();
        assert!(matches!(err, LibraryError::StaleToken), "{err:?}");
    }

    // NOT execution-compared — Part A unreadable rule for library:
    // corrupt payload preserved verbatim, edits refused, reads empty.
    #[tokio::test]
    async fn unreadable_payload_refuses_edits_and_preserves_bytes() {
        let (repo, store, _clock) = sut(1_000);
        store.put(&library_payload_key(1), "{not json").await.unwrap();
        repo.ensure_loaded().await.expect("load");

        assert!(repo.payload_unreadable());
        assert!(repo.snapshot().payload_unreadable);
        assert!(repo.snapshot().items.is_empty());
        assert!(!repo.is_saved("tt-a", Some("movie")));

        let token = repo.token();
        let item = litem("tt-a", "movie");
        assert!(matches!(
            repo.save(&token, &item).await,
            Err(LibraryError::PayloadUnreadable(_))
        ));
        assert!(matches!(
            repo.toggle_saved(&token, &item, &[], &[], &BTreeSet::new()).await,
            Err(LibraryError::PayloadUnreadable(_))
        ));
        assert!(matches!(
            repo.remove_by_id(&token, "tt-a").await,
            Err(LibraryError::PayloadUnreadable(_))
        ));
        assert!(matches!(
            repo.remove(&token, "tt-a", "movie").await,
            Err(LibraryError::PayloadUnreadable(_))
        ));
        assert!(matches!(
            repo.apply_status_changes(
                &token,
                &[LibraryStatusChange {
                    content_id: "tt-a".to_string(),
                    content_type: "movie".to_string(),
                    status: TrackingListStatus::Completed,
                    status_updated_at_epoch_ms: 9_999,
                }],
            )
            .await,
            Err(LibraryError::PayloadUnreadable(_))
        ));

        // Automation with nothing to apply is an empty no-op.
        assert_eq!(
            repo.run_status_automation_once(&token, &[], &[], &BTreeSet::new())
                .await
                .expect("automation no-op"),
            0
        );

        // Original bytes untouched.
        let raw = store.get(&library_payload_key(1)).await.unwrap().expect("raw");
        assert_eq!(raw, "{not json");

        // Blank payload is readable-empty (Kotlin loadFromDisk trim).
        let (repo2, store2, _clock2) = sut(1_000);
        store2.put(&library_payload_key(1), "  ").await.unwrap();
        repo2.ensure_loaded().await.expect("load blank");
        assert!(!repo2.payload_unreadable());
        let token2 = repo2.token();
        repo2.save(&token2, &item).await.expect("save over blank");
    }

    // NOT execution-compared — unknown fields + delta bookkeeping
    // survive a decode→persist cycle (Phase 3 payload rule).
    #[tokio::test]
    async fn unknown_fields_survive_rewrite() {
        let (repo, store, _clock) = sut(8_000);
        let payload = json!({
            "items": [
                {"id": "tt-old", "type": "movie", "name": "Old", "savedAtEpochMs": 100, "status": "watching", "statusUpdatedAt": 100, "futureItemField": {"x": 1}}
            ],
            "deltaCursorEventId": 42,
            "deltaInitialized": true,
            "snapshotVersion": 1,
            "futureTopField": "keep-me"
        });
        store
            .put(&library_payload_key(1), &payload.to_string())
            .await
            .unwrap();
        let token = loaded_token(&repo).await;
        repo.save(&token, &litem("tt-new", "movie")).await.expect("save");

        let raw = store.get(&library_payload_key(1)).await.unwrap().expect("raw");
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["futureTopField"], json!("keep-me"));
        assert_eq!(value["deltaCursorEventId"], json!(42));
        assert_eq!(value["deltaInitialized"], json!(true));
        assert_eq!(value["snapshotVersion"], json!(1));
        let old = value["items"].as_array().unwrap().iter().find(|i| i["id"] == "tt-old").expect("old");
        assert_eq!(old["futureItemField"], json!({"x": 1}));
    }

    // NOT execution-compared — profile-scoped keys + switch reload.
    #[tokio::test]
    async fn profile_isolation_and_switch() {
        let (repo, store, _clock) = sut(1_000);
        for (profile, id) in [(1i64, "tt-p1"), (2i64, "tt-p2")] {
            let payload = json!({
                "items": [{"id": id, "type": "movie", "name": id, "savedAtEpochMs": 10}]
            });
            store
                .put(&library_payload_key(profile), &payload.to_string())
                .await
                .unwrap();
        }
        repo.ensure_loaded().await.expect("load p1");
        assert!(repo.is_saved("tt-p1", Some("movie")));
        assert!(!repo.is_saved("tt-p2", Some("movie")));

        let token2 = repo.on_profile_changed(2).await.expect("switch p2");
        assert!(repo.is_saved("tt-p2", Some("movie")));
        assert!(!repo.is_saved("tt-p1", Some("movie")));
        repo.remove_by_id(&token2, "tt-p2").await.expect("remove p2 item");

        // Profile 1's raw payload untouched by the profile-2 edit.
        let p1_raw = store.get(&library_payload_key(1)).await.unwrap().expect("p1 raw");
        assert!(p1_raw.contains("tt-p1"), "{p1_raw}");
        repo.on_profile_changed(1).await.expect("switch back");
        assert!(repo.is_saved("tt-p1", Some("movie")));
        assert!(!repo.is_saved("tt-p2", Some("movie")));
    }

    // NOT execution-compared — mirrors LibraryLocalState.kt:299
    // (§6.2 `library_remove_by_id_across_types`, §5 deletions row).
    #[tokio::test]
    async fn library_remove_by_id_across_types() {
        let (repo, store, _clock) = sut(3_000);
        let token = loaded_token(&repo).await;
        repo.save(&token, &litem("tt-dual", "movie")).await.expect("save movie");
        repo.save(&token, &litem("tt-dual", "series")).await.expect("save series");
        assert_eq!(repo.snapshot().items.len(), 2, "same id under two types");

        assert_eq!(
            repo.remove_by_id(&token, "tt-dual").await.expect("removeById"),
            2,
            "all type variants removed"
        );
        assert!(repo.snapshot().items.is_empty());
        assert_eq!(
            repo.snapshot().pending_delete_keys.len(),
            2,
            "per-key pending deletes recorded"
        );

        let repo2 = LibraryRepository::new(store, Arc::new(ManualClock::at_epoch_ms(4_000)), 1);
        repo2.ensure_loaded().await.expect("reload");
        assert!(repo2.snapshot().items.is_empty(), "multi-type removal persisted");
    }

    // Key format pins the Q1-A importer agreement.
    #[test]
    fn payload_key_matches_importer_prefix() {
        assert_eq!(library_payload_key(1), "library_library_payload_1");
        assert_eq!(library_payload_key(7), "library_library_payload_7");
    }
}
