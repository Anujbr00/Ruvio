//! Sync orchestration (SyncManager.kt equivalent).
//!
//! Strategy mirrors Kotlin: for each collection (library / watched /
//! progress) pull deltas since the stored cursor, apply events
//! (upsert/delete), push local winners, advance cursor to the max
//! applied event id. Phase 6b enabled the flow (was RB-3 disabled):
//! library application is the Kotlin reconciler
//! (`ruvio_library::library_rules::reconcile_library_delta`);
//! watched/progress application mirrors the repositories' delta
//! decisions with freshness standing in for dirty-key preservation
//! (this engine is stateless; it cannot observe local deletions,
//! so it issues no delete RPCs).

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
    ///
    /// Phase 6b: enabled with operation-aware delta application.
    /// Per domain: delta pull -> apply events (upsert/delete) ->
    /// push local winners -> advance cursor to the max applied
    /// event id. A failed pull records an error, keeps local
    /// contents, skips the push for that domain, and does NOT
    /// advance the cursor (pull -> merge -> push invariant).
    /// The engine is stateless (no dirty-key tracking like the
    /// Kotlin repositories), so dirty preservation is approximated
    /// by freshness: a locally-newer row is kept and pushed, a
    /// remotely-newer row wins application. Local deletions are
    /// not observable from slices, so the engine issues no delete
    /// RPCs; the client's delete entry points serve
    /// repository-level wiring.
    pub async fn sync_all(
        &self,
        profile_id: i64,
        local_library: &[LibraryItem],
        local_watched: &[WatchedItem],
        local_progress: &[WatchProgressEntry],
        since: SyncCursors,
    ) -> Result<(SyncReport, MergedState, SyncCursors)> {
        let mut report = SyncReport::default();
        let mut cursors = since;

        // ---- Library: delta events via the Kotlin reconciler ----
        let merged_library = match self.client.pull_library_delta(profile_id, cursors.library, 500).await {
            Ok(events) => {
                report.library_pulled = events.len();
                let local_by_key: std::collections::BTreeMap<String, LibraryItem> = local_library
                    .iter()
                    .map(|i| (ruvio_library::library_rules::library_item_key(&i.id, &i.media_type), i.clone()))
                    .collect();
                let empty: std::collections::BTreeMap<String, LibrarySyncKey> = Default::default();
                let rec = ruvio_library::library_rules::reconcile_library_delta(
                    &events,
                    &local_by_key,
                    &empty,
                    &empty,
                    cursors.library,
                );
                cursors.library = rec.cursor_event_id;
                // Push local winners against the remote post-delta state.
                // Keys deleted by this delta batch are excluded:
                // pushing them would resurrect remotely-deleted rows.
                let remote_by_key = remote_library_by_key(&events);
                let deleted = library_deleted_keys(&events);
                let to_push: Vec<LibraryItem> = local_library
                    .iter()
                    .filter(|item| {
                        let key = ruvio_library::library_rules::library_item_key(&item.id, &item.media_type);
                        if deleted.contains(&key) {
                            return false;
                        }
                        match remote_by_key.get(&key) {
                            None => true,
                            Some(remote) => {
                                item.saved_at_epoch_ms > remote.saved_at_epoch_ms
                                    || item.status_updated_at_epoch_ms > remote.status_updated_at_epoch_ms
                            }
                        }
                    })
                    .cloned()
                    .collect();
                if !to_push.is_empty() {
                    if let Err(e) = self.client.push_library_items(profile_id, &to_push).await {
                        report.errors.push(format!("library push: {e}"));
                    } else {
                        report.library_pushed = to_push.len();
                    }
                }
                rec.items_by_key.into_values().collect()
            }
            Err(e) => {
                report.errors.push(format!("library pull: {e}"));
                local_library.to_vec()
            }
        };

        // ---- Watched: delta events, freshness-guarded upserts ----
        let merged_watched = match self.client.pull_watched_delta(profile_id, cursors.watched, 500).await {
            Ok(events) => {
                report.watched_pulled = events.len();
                cursors.watched = std::cmp::max(
                    cursors.watched,
                    events.iter().map(|e| e.event_id).max().unwrap_or(cursors.watched),
                );
                let remote_by_key = remote_watched_by_key(&events);
                let merged = apply_watched_delta_events(local_watched, &events);
                let delete_events: Vec<&WatchedDeltaEvent> = events
                    .iter()
                    .filter(|e| e.operation.trim().eq_ignore_ascii_case("delete"))
                    .collect();
                let to_push: Vec<WatchedItem> = local_watched
                    .iter()
                    .filter(|item| {
                        !delete_events.iter().any(|e| watched_delete_matches(e, item))
                    })
                    .filter(|item| match remote_by_key.get(&watched_key_of(item)) {
                        None => true,
                        Some(remote) => item.marked_at_epoch_ms > remote.marked_at_epoch_ms,
                    })
                    .cloned()
                    .collect();
                if !to_push.is_empty() {
                    if let Err(e) = self.client.push_watched(profile_id, &to_push).await {
                        report.errors.push(format!("watched push: {e}"));
                    } else {
                        report.watched_pushed = to_push.len();
                    }
                }
                merged
            }
            Err(e) => {
                report.errors.push(format!("watched pull: {e}"));
                local_watched.to_vec()
            }
        };

        // ---- Progress: delta events, resolved keys, freshness ----
        let merged_progress = match self.client.pull_progress_delta(profile_id, cursors.progress, 500).await {
            Ok(events) => {
                report.progress_pulled = events.len();
                cursors.progress = std::cmp::max(
                    cursors.progress,
                    events.iter().map(|e| e.event_id).max().unwrap_or(cursors.progress),
                );
                let local_by_key = progress_by_resolved_key(local_progress);
                let remote_by_key = remote_progress_by_key(&events, &local_by_key);
                let merged = apply_progress_delta_events(local_progress, &events);
                let deleted = progress_deleted_keys(&events);
                let to_push: Vec<WatchProgressEntry> = local_progress
                    .iter()
                    .filter(|item| {
                        let key = ruvio_library::progress::resolved_progress_key(item);
                        if deleted.contains(&key) {
                            return false;
                        }
                        match remote_by_key.get(&key) {
                            None => true,
                            Some(remote) => ruvio_library::progress::is_fresher_than(item, remote),
                        }
                    })
                    .cloned()
                    .collect();
                if !to_push.is_empty() {
                    if let Err(e) = self.client.push_progress(profile_id, &to_push).await {
                        report.errors.push(format!("progress push: {e}"));
                    } else {
                        report.progress_pushed = to_push.len();
                    }
                }
                merged
            }
            Err(e) => {
                report.errors.push(format!("progress pull: {e}"));
                local_progress.to_vec()
            }
        };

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

// ---------- Delta application helpers (phase 6b) ----------

fn sorted_events<T>(events: &[T], id_of: impl Fn(&T) -> i64) -> Vec<&T> {
    let mut sorted: Vec<&T> = events.iter().collect();
    sorted.sort_by_key(|e| id_of(e));
    sorted
}

/// Keys whose latest delta event is a delete (push exclusion set:
/// locally-present rows deleted remotely in this batch must not
/// be pushed back).
pub fn library_deleted_keys(events: &[LibraryDeltaEvent]) -> std::collections::BTreeSet<String> {
    let mut latest: std::collections::BTreeMap<String, &LibraryDeltaEvent> = Default::default();
    for event in sorted_events(events, |e| e.event_id) {
        latest.insert(
            ruvio_library::library_rules::library_item_key(&event.item.id, &event.item.media_type),
            event,
        );
    }
    latest
        .into_iter()
        .filter(|(_, e)| e.operation.trim().eq_ignore_ascii_case("delete"))
        .map(|(k, _)| k)
        .collect()
}

/// Kotlin delete-key match (primary key or stable fallback):
/// same id + season/episode, types equal or both episodic.
pub fn watched_delete_matches(event: &WatchedDeltaEvent, item: &WatchedItem) -> bool {
    if watched_key_of(item) == watched_key(&event.content_type, &event.content_id, event.season, event.episode) {
        return true;
    }
    item.id == event.content_id
        && item.season == event.season
        && item.episode == event.episode
        && (item.media_type.eq_ignore_ascii_case(&event.content_type)
            || (ruvio_library::watched::is_episodic_type(Some(&event.content_type))
                && ruvio_library::watched::is_episodic_type(Some(&item.media_type))))
}

/// Resolved keys whose latest progress delta event is a delete.
pub fn progress_deleted_keys(events: &[ProgressDeltaEvent]) -> std::collections::BTreeSet<String> {
    latest_progress_events(events)
        .into_iter()
        .filter(|(_, e)| e.operation.trim().eq_ignore_ascii_case("delete"))
        .map(|(k, _)| k)
        .collect()
}

/// Remote library state after applying delta events onto empty
/// (latest upsert per key; deletes remove). Push-selection input.
pub fn remote_library_by_key(
    events: &[LibraryDeltaEvent],
) -> std::collections::BTreeMap<String, LibraryItem> {
    let mut by_key: std::collections::BTreeMap<String, LibraryItem> = Default::default();
    for event in sorted_events(events, |e| e.event_id) {
        let key = ruvio_library::library_rules::library_item_key(&event.item.id, &event.item.media_type);
        match event.operation.trim().to_lowercase().as_str() {
            "upsert" => {
                by_key.insert(key, event.item.clone());
            }
            "delete" => {
                by_key.remove(&key);
            }
            _ => {}
        }
    }
    by_key
}

fn watched_item_from_event(event: &WatchedDeltaEvent) -> WatchedItem {
    WatchedItem {
        extra: Default::default(),
        id: event.content_id.clone(),
        media_type: event.content_type.clone(),
        name: event.title.clone(),
        poster: None,
        release_info: None,
        season: event.season,
        episode: event.episode,
        video_id: None,
        tracking_provider_id: None,
        tracking_provider_item_id: None,
        tracking_source_url: None,
        marked_at_epoch_ms: ruvio_library::watched::normalize_watched_marked_at(event.watched_at),
    }
}

/// Remote watched state after applying delta events onto empty.
pub fn remote_watched_by_key(
    events: &[WatchedDeltaEvent],
) -> std::collections::BTreeMap<String, WatchedItem> {
    let mut by_key: std::collections::BTreeMap<String, WatchedItem> = Default::default();
    for event in sorted_events(events, |e| e.event_id) {
        let key = watched_key(&event.content_type, &event.content_id, event.season, event.episode);
        match event.operation.trim().to_lowercase().as_str() {
            "upsert" => {
                by_key.insert(key, watched_item_from_event(event));
            }
            "delete" => {
                by_key.remove(&key);
            }
            _ => {}
        }
    }
    by_key
}

/// Apply watched delta events onto local items (Kotlin
/// `applyWatchedDeltaEvents`, stateless adaptation): upserts win
/// unless the local row is strictly newer (dirty-preservation
/// approximation); deletes remove by key with the Kotlin fallback
/// (id + season/episode + episodic-type-compatible type).
pub fn apply_watched_delta_events(
    local: &[WatchedItem],
    events: &[WatchedDeltaEvent],
) -> Vec<WatchedItem> {
    let mut by_key: std::collections::BTreeMap<String, WatchedItem> = local
        .iter()
        .map(|item| (watched_key_of(item), item.clone()))
        .collect();
    for event in sorted_events(events, |e| e.event_id) {
        let key = watched_key(&event.content_type, &event.content_id, event.season, event.episode);
        match event.operation.trim().to_lowercase().as_str() {
            "upsert" => {
                let remote = watched_item_from_event(event);
                match by_key.get(&key) {
                    Some(existing) if existing.marked_at_epoch_ms > remote.marked_at_epoch_ms => {}
                    _ => {
                        by_key.insert(key, remote);
                    }
                }
            }
            "delete" => {
                if by_key.remove(&key).is_none() {
                    let fallback = by_key
                        .iter()
                        .find(|(_, item)| watched_delete_matches(event, item))
                        .map(|(k, _)| k.clone());
                    if let Some(k) = fallback {
                        by_key.remove(&k);
                    }
                }
            }
            _ => {}
        }
    }
    by_key.into_values().collect()
}

/// Local progress rows keyed by resolved progress key (fresher
/// row wins on duplicate keys, Kotlin `newestByProgressKey`).
pub fn progress_by_resolved_key(
    local: &[WatchProgressEntry],
) -> std::collections::BTreeMap<String, WatchProgressEntry> {
    let mut by_key: std::collections::BTreeMap<String, WatchProgressEntry> = Default::default();
    for entry in local {
        let entry = ruvio_library::progress::with_resolved_progress_key(entry);
        let key = ruvio_library::progress::resolved_progress_key(&entry);
        match by_key.get(&key) {
            Some(existing) if !ruvio_library::progress::is_fresher_than(&entry, existing) => {}
            _ => {
                by_key.insert(key, entry);
            }
        }
    }
    by_key
}

/// Build the local entry for a progress delta upsert, mirroring
/// Kotlin `ProgressDeltaEvent.toProgressSyncRecord().toWatchProgressEntry(cached)`
/// (device-local fields preserved from the cached row).
pub fn progress_entry_from_event(
    event: &ProgressDeltaEvent,
    cached: Option<&WatchProgressEntry>,
) -> WatchProgressEntry {
    let completion_fraction = cached
        .filter(|c| c.duration_ms == event.duration)
        .and_then(|c| c.completion_fraction);
    WatchProgressEntry {
        extra: cached.map(|c| c.extra.clone()).unwrap_or_default(),
        last_source_url: cached.and_then(|c| c.last_source_url.clone()),
        content_type: event.content_type.clone(),
        parent_meta_id: event.content_id.clone(),
        parent_meta_type: cached
            .map(|c| c.parent_meta_type.clone())
            .unwrap_or_else(|| event.content_type.clone()),
        video_id: event.video_id.clone(),
        title: cached
            .and_then(|c| {
                if c.title.trim().is_empty() {
                    None
                } else {
                    Some(c.title.clone())
                }
            })
            .unwrap_or_else(|| event.content_id.clone()),
        logo: cached.and_then(|c| c.logo.clone()),
        poster: cached.and_then(|c| c.poster.clone()),
        background: cached.and_then(|c| c.background.clone()),
        season_number: event.season,
        episode_number: event.episode,
        episode_title: cached.and_then(|c| c.episode_title.clone()),
        episode_thumbnail: cached.and_then(|c| c.episode_thumbnail.clone()),
        last_position_ms: event.position,
        duration_ms: event.duration,
        last_updated_epoch_ms: event.last_watched,
        provider_name: cached.and_then(|c| c.provider_name.clone()),
        provider_addon_id: cached.and_then(|c| c.provider_addon_id.clone()),
        last_stream_title: cached.and_then(|c| c.last_stream_title.clone()),
        last_stream_subtitle: cached.and_then(|c| c.last_stream_subtitle.clone()),
        pause_description: cached.and_then(|c| c.pause_description.clone()),
        is_completed: ruvio_library::progress::is_watch_progress_complete(
            event.position,
            event.duration,
            false,
            completion_fraction,
        ),
        progress_percent: cached.and_then(|c| c.progress_percent),
        completion_fraction,
        source: cached
            .map(|c| c.source.clone())
            .unwrap_or_else(|| WATCH_PROGRESS_SOURCE_LOCAL.to_string()),
        tracking_provider_id: cached.and_then(|c| c.tracking_provider_id.clone()),
        tracking_provider_item_id: cached.and_then(|c| c.tracking_provider_item_id.clone()),
        tracking_source_url: cached.and_then(|c| c.tracking_source_url.clone()),
        progress_key: Some(ruvio_library::progress::resolved_progress_key_for_event(event)),
        excluded_next_up_seasons: cached.map(|c| c.excluded_next_up_seasons.clone()).unwrap_or_default(),
    }
}

/// Latest progress event per resolved key (Kotlin
/// `latestEventByProgressKey`): upserts require a non-blank video
/// id; blank keys are skipped.
fn latest_progress_events(
    events: &[ProgressDeltaEvent],
) -> std::collections::BTreeMap<String, &ProgressDeltaEvent> {
    let mut latest: std::collections::BTreeMap<String, &ProgressDeltaEvent> = Default::default();
    for event in sorted_events(events, |e| e.event_id) {
        let key = ruvio_library::progress::resolved_progress_key_for_event(event);
        if key.trim().is_empty() {
            continue;
        }
        match event.operation.trim().to_lowercase().as_str() {
            "delete" => {
                latest.insert(key, event);
            }
            "upsert" => {
                if !event.video_id.trim().is_empty() {
                    latest.insert(key, event);
                }
            }
            _ => {}
        }
    }
    latest
}

/// Remote progress state after applying delta events onto empty
/// (cached fields taken from the local row for freshness inputs).
pub fn remote_progress_by_key(
    events: &[ProgressDeltaEvent],
    local_by_key: &std::collections::BTreeMap<String, WatchProgressEntry>,
) -> std::collections::BTreeMap<String, WatchProgressEntry> {
    let mut by_key: std::collections::BTreeMap<String, WatchProgressEntry> = Default::default();
    for (key, event) in latest_progress_events(events) {
        if event.operation.trim().eq_ignore_ascii_case("upsert") {
            by_key.insert(
                key.clone(),
                progress_entry_from_event(event, local_by_key.get(&key)),
            );
        }
    }
    by_key
}

/// Apply progress delta events onto local items (Kotlin
/// `applyWatchProgressDeltaEvents` + `decideWatchProgressDeltaEvent`,
/// stateless adaptation): latest event per resolved key wins;
/// upserts replace unless the local row is strictly fresher.
pub fn apply_progress_delta_events(
    local: &[WatchProgressEntry],
    events: &[ProgressDeltaEvent],
) -> Vec<WatchProgressEntry> {
    let mut by_key = progress_by_resolved_key(local);
    for (key, event) in latest_progress_events(events) {
        if event.operation.trim().eq_ignore_ascii_case("delete") {
            by_key.remove(&key);
            continue;
        }
        let updated = progress_entry_from_event(event, by_key.get(&key));
        match by_key.get(&key) {
            None => {
                by_key.insert(key, updated);
            }
            Some(current) if current == &updated => {}
            Some(current) if ruvio_library::progress::is_fresher_than(current, &updated) => {}
            _ => {
                by_key.insert(key, updated);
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

    fn watched_item(id: &str, media_type: &str, marked_at: i64) -> WatchedItem {
        WatchedItem {
            id: id.to_string(),
            media_type: media_type.to_string(),
            name: id.to_string(),
            marked_at_epoch_ms: marked_at,
            ..Default::default()
        }
    }

    fn watched_event(
        event_id: i64,
        operation: &str,
        content_id: &str,
        content_type: &str,
        watched_at: i64,
    ) -> WatchedDeltaEvent {
        WatchedDeltaEvent {
            event_id,
            operation: operation.to_string(),
            content_id: content_id.to_string(),
            content_type: content_type.to_string(),
            title: content_id.to_string(),
            watched_at,
            ..Default::default()
        }
    }

    #[test]
    fn watched_upsert_respects_newer_local_and_delete_removes() {
        let local = vec![
            watched_item("tt1", "movie", 1000),
            watched_item("tt2", "movie", 500),
        ];
        let events = vec![
            // Older remote upsert for tt1: local newer row preserved.
            watched_event(1, "upsert", "tt1", "movie", 100),
            // Newer remote upsert for tt2: remote wins.
            watched_event(2, "upsert", "tt2", "movie", 9000),
            // Brand-new remote row tt3.
            watched_event(3, "upsert", "tt3", "movie", 10),
            // Delete tt2.
            watched_event(4, "delete", "tt2", "movie", 0),
        ];
        let merged = apply_watched_delta_events(&local, &events);
        assert_eq!(merged.len(), 2);
        let tt1 = merged.iter().find(|i| i.id == "tt1").unwrap();
        assert_eq!(tt1.marked_at_epoch_ms, 1000);
        assert!(merged.iter().any(|i| i.id == "tt3"));
        assert!(!merged.iter().any(|i| i.id == "tt2"));
    }

    #[test]
    fn watched_delete_fallback_matches_episodic_type_alias() {
        let mut local_item = watched_item("tt9", "series", 100);
        local_item.season = Some(1);
        local_item.episode = Some(2);
        let local = vec![local_item];
        // Delete arrives with the other episodic alias type ("tv"):
        // primary key misses, fallback (id + s/e + episodic) hits.
        let mut ev = watched_event(1, "delete", "tt9", "tv", 0);
        ev.season = Some(1);
        ev.episode = Some(2);
        let merged = apply_watched_delta_events(&local, &[ev]);
        assert!(merged.is_empty());
    }

    fn progress_entry(parent: &str, video: &str, updated: i64, position: i64) -> WatchProgressEntry {
        WatchProgressEntry {
            content_type: "movie".to_string(),
            parent_meta_id: parent.to_string(),
            video_id: video.to_string(),
            title: parent.to_string(),
            last_position_ms: position,
            duration_ms: 3_600_000,
            last_updated_epoch_ms: updated,
            ..Default::default()
        }
    }

    fn progress_event(
        event_id: i64,
        operation: &str,
        content_id: &str,
        video_id: &str,
        last_watched: i64,
        position: i64,
    ) -> ProgressDeltaEvent {
        ProgressDeltaEvent {
            event_id,
            operation: operation.to_string(),
            content_id: content_id.to_string(),
            content_type: "movie".to_string(),
            video_id: video_id.to_string(),
            position,
            duration: 3_600_000,
            last_watched,
            ..Default::default()
        }
    }

    #[test]
    fn progress_upsert_delete_and_fresher_local_preserved() {
        let local = vec![
            progress_entry("tt1", "v1", 2000, 100_000),
            progress_entry("tt2", "v2", 2000, 100_000),
        ];
        let events = vec![
            // Older remote upsert for tt1: local fresher row preserved.
            progress_event(1, "upsert", "tt1", "v1", 1000, 50_000),
            // Newer remote upsert for tt2: remote wins, cached title kept.
            progress_event(2, "upsert", "tt2", "v2", 3000, 200_000),
            // Delete tt2 after the upsert (latest event per key wins).
            progress_event(3, "delete", "tt2", "", 0, 0),
            // New remote row tt3.
            progress_event(4, "upsert", "tt3", "v3", 10, 5_000),
        ];
        let merged = apply_progress_delta_events(&local, &events);
        assert_eq!(merged.len(), 2);
        let tt1 = merged.iter().find(|e| e.parent_meta_id == "tt1").unwrap();
        assert_eq!(tt1.last_updated_epoch_ms, 2000);
        assert_eq!(tt1.last_position_ms, 100_000);
        let tt3 = merged.iter().find(|e| e.parent_meta_id == "tt3").unwrap();
        assert_eq!(tt3.progress_key.as_deref(), Some("tt3"));
        assert_eq!(tt3.title, "tt3"); // no cached row: title falls back to content id
        assert!(!merged.iter().any(|e| e.parent_meta_id == "tt2"));
    }

    #[test]
    fn remote_library_by_key_applies_upsert_then_delete() {
        let events = vec![
            LibraryDeltaEvent { event_id: 1, operation: "upsert".into(), item: lib_item("tt1", 100) },
            LibraryDeltaEvent { event_id: 2, operation: "upsert".into(), item: lib_item("tt2", 100) },
            LibraryDeltaEvent { event_id: 3, operation: "delete".into(), item: lib_item("tt1", 0) },
        ];
        let remote = remote_library_by_key(&events);
        assert_eq!(remote.len(), 1);
        assert!(remote.values().any(|i| i.id == "tt2"));
    }
}
