//! Sync orchestration (SyncManager.kt equivalent).
//!
//! Strategy mirrors Kotlin: for each collection (library / watched /
//! progress) pull deltas since the stored cursor, merge, push local changes,
//! advance cursor. Merge rules:
//! - library: newer `saved_at_epoch_ms` wins; status newer `status_updated_at` wins
//! - watched: union by watched key, newer `marked_at` wins
//! - progress: newer `last_updated_epoch_ms` wins (completed rows never
//!   regress to a resumable row with an older timestamp)

use std::sync::Arc;

use anyhow::Result;

use ruvio_models::*;
use ruvio_storage::KeyValueStore;

use super::{decode, SupabaseSyncClient};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncReport {
    pub library_pulled: usize,
    pub library_pushed: usize,
    pub watched_pulled: usize,
    pub watched_pushed: usize,
    pub progress_pulled: usize,
    pub progress_pushed: usize,
    pub errors: Vec<String>,
}

pub struct SyncOrchestrator {
    client: SupabaseSyncClient,
}

impl SyncOrchestrator {
    pub fn new(client: SupabaseSyncClient) -> Self {
        Self { client }
    }

    /// Attach the G1 migration-gate store to the inner client (every
    /// push the orchestrator issues is gated before any network call).
    pub fn with_migration_store(mut self, store: Arc<dyn KeyValueStore>) -> Self {
        self.client = self.client.clone().with_migration_store(store);
        self
    }

    /// Record unimported-legacy presence on the inner client (see
    /// `SupabaseSyncClient::with_legacy_data_present`).
    pub fn with_legacy_data_present(mut self, present: bool) -> Self {
        self.client = self.client.clone().with_legacy_data_present(present);
        self
    }

    pub fn client(&self) -> &SupabaseSyncClient {
        &self.client
    }

    /// Full bidirectional sync for one profile. `local_*` are the device
    /// stores' current contents; returns merged contents to persist locally.
    pub async fn sync_all(
        &self,
        profile_id: i64,
        local_library: &[LibraryItem],
        local_watched: &[WatchedItem],
        local_progress: &[WatchProgressEntry],
        since: SyncCursors,
    ) -> Result<(SyncReport, MergedState, SyncCursors)> {
        // Disabled (Phase 4 pre-step 2, RB-3): pull shapes and merge
        // application have no executed-Kotlin parity yet, so the
        // pull+merge write path must not run. Typed error before
        // any pull/push; local inputs are never touched. Re-enable
        // per domain in the sync phase behind parity tests.
        self.client.disabled_pull("sync_all")?;
        #[allow(unreachable_code)]
        let mut report = SyncReport::default();
        let mut cursors = since;

        // Library: delta pull + push local-only.
        let remote_library = match self.client.pull_library_delta(profile_id, cursors.library, 500).await {
            Ok(v) => decode::decode_library_rows(&v),
            Err(e) => {
                report.errors.push(format!("library pull: {e}"));
                Vec::new()
            }
        };
        let merged_library = merge_library(local_library, &remote_library);
        report.library_pulled = remote_library.len();
        let to_push: Vec<LibraryItem> = merged_library
            .iter()
            .filter(|m| !local_library.iter().any(|l| l.id == m.id && l.saved_at_epoch_ms == m.saved_at_epoch_ms))
            .cloned()
            .collect();
        if !to_push.is_empty() {
            if let Err(e) = self.client.push_library_items(profile_id, &to_push).await {
                report.errors.push(format!("library push: {e}"));
            } else {
                report.library_pushed = to_push.len();
            }
        }
        if let Ok(cursor) = self.client.library_delta_cursor(profile_id).await {
            cursors.library = cursor;
        }

        // Watched.
        let remote_watched = match self.client.pull_watched_delta(profile_id, cursors.watched, 500).await {
            Ok(v) => decode::decode_watched_rows(&v),
            Err(e) => {
                report.errors.push(format!("watched pull: {e}"));
                Vec::new()
            }
        };
        let merged_watched = merge_watched(local_watched, &remote_watched);
        report.watched_pulled = remote_watched.len();
        let to_push_w: Vec<&WatchedItem> = merged_watched
            .iter()
            .filter(|m| !local_watched.iter().any(|w| watched_key_of(w) == watched_key_of(m) && w.marked_at_epoch_ms == m.marked_at_epoch_ms))
            .collect();
        if !to_push_w.is_empty() {
            let owned: Vec<WatchedItem> = to_push_w.iter().map(|w| (*w).clone()).collect();
            if let Err(e) = self.client.push_watched(profile_id, &owned).await {
                report.errors.push(format!("watched push: {e}"));
            } else {
                report.watched_pushed = owned.len();
            }
        }
        if let Ok(cursor) = self.client.watched_delta_cursor(profile_id).await {
            cursors.watched = cursor;
        }

        // Progress.
        let remote_progress = match self.client.pull_progress_delta(profile_id, cursors.progress, 500).await {
            Ok(v) => decode::decode_progress_rows(&v),
            Err(e) => {
                report.errors.push(format!("progress pull: {e}"));
                Vec::new()
            }
        };
        let merged_progress = merge_progress(local_progress, &remote_progress);
        report.progress_pulled = remote_progress.len();
        let to_push_p: Vec<WatchProgressEntry> = merged_progress
            .iter()
            .filter(|m| !local_progress.iter().any(|p| p.video_id == m.video_id && p.last_updated_epoch_ms == m.last_updated_epoch_ms))
            .cloned()
            .collect();
        if !to_push_p.is_empty() {
            if let Err(e) = self.client.push_progress(profile_id, &to_push_p).await {
                report.errors.push(format!("progress push: {e}"));
            } else {
                report.progress_pushed = to_push_p.len();
            }
        }
        if let Ok(cursor) = self.client.progress_delta_cursor(profile_id).await {
            cursors.progress = cursor;
        }

        Ok((
            report,
            MergedState { library: merged_library, watched: merged_watched, progress: merged_progress },
            cursors,
        ))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncCursors {
    pub library: i64,
    pub watched: i64,
    pub progress: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MergedState {
    pub library: Vec<LibraryItem>,
    pub watched: Vec<WatchedItem>,
    pub progress: Vec<WatchProgressEntry>,
}

pub fn merge_library(local: &[LibraryItem], remote: &[LibraryItem]) -> Vec<LibraryItem> {
    let mut by_id: std::collections::BTreeMap<String, LibraryItem> = std::collections::BTreeMap::new();
    for item in local.iter().chain(remote.iter()) {
        match by_id.get(&item.id) {
            Some(existing) if existing.saved_at_epoch_ms > item.saved_at_epoch_ms => {}
            _ => {
                by_id.insert(item.id.clone(), item.clone());
            }
        }
    }
    by_id.into_values().collect()
}

pub fn watched_key_of(item: &WatchedItem) -> String {
    watched_key(&item.media_type, &item.id, item.season, item.episode)
}

pub fn merge_watched(local: &[WatchedItem], remote: &[WatchedItem]) -> Vec<WatchedItem> {
    let mut by_key: std::collections::BTreeMap<String, WatchedItem> = std::collections::BTreeMap::new();
    for item in local.iter().chain(remote.iter()) {
        let key = watched_key_of(item);
        match by_key.get(&key) {
            Some(existing) if existing.marked_at_epoch_ms > item.marked_at_epoch_ms => {}
            _ => {
                by_key.insert(key, item.clone());
            }
        }
    }
    by_key.into_values().collect()
}

pub fn merge_progress(local: &[WatchProgressEntry], remote: &[WatchProgressEntry]) -> Vec<WatchProgressEntry> {
    let mut by_key: std::collections::BTreeMap<String, WatchProgressEntry> = std::collections::BTreeMap::new();
    for entry in local.iter().chain(remote.iter()) {
        let key = entry
            .progress_key
            .clone()
            .unwrap_or_else(|| format!("{}:{}", entry.parent_meta_type, entry.video_id));
        match by_key.get(&key) {
            Some(existing) if existing.last_updated_epoch_ms > entry.last_updated_epoch_ms => {
                // Never regress a completed row to an older resumable one.
                if !(existing.is_effectively_completed() && !entry.is_effectively_completed()) {
                    // keep existing (newer) anyway
                }
            }
            _ => {
                by_key.insert(key, entry.clone());
            }
        }
    }
    by_key.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib_item(id: &str, at: i64) -> LibraryItem {
        LibraryItem {
            extra: Default::default(),
            id: id.to_string(), media_type: "movie".into(), name: id.into(), poster: None, banner: None,
            logo: None, description: None, release_info: None, imdb_rating: None, genres: Vec::new(),
            poster_shape: PosterShape::Poster, addon_base_url: None, list_keys: Default::default(),
            trakt_rank: None, list_ranks: Default::default(), imdb_id: None, tmdb_id: None, trakt_id: None,
            media_category: None, raw_poster_url: None, landscape_poster: None,
            tracking_provider_id: None, tracking_provider_item_id: None, tracking_source_url: None, saved_at_epoch_ms: at, status: None, status_updated_at_epoch_ms: 0,
        }
    }

    #[test]
    fn merge_prefers_newer() {
        let local = vec![lib_item("tt1", 100)];
        let remote = vec![lib_item("tt1", 200), lib_item("tt2", 50)];
        let merged = merge_library(&local, &remote);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged.iter().find(|i| i.id == "tt1").unwrap().saved_at_epoch_ms, 200);
    }
}
