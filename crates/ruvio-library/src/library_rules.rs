//! Library status/key/reconciliation rules. Ports
//! `LibraryStatusRules.kt`, the key/status helpers in
//! `LibraryLocalState.kt`, and `LibrarySyncReconciler.kt`.
//!
//! Map outputs use `BTreeMap` (Kotlin uses insertion-ordered maps;
//! consumers sort before display, so ordering is not observable).

use crate::watched::watched_item_keys;
use ruvio_models::{
    LibraryDeltaEvent, LibraryItem, LibraryStatusChange, LibrarySyncKey, TrackingListStatus,
    WatchProgressEntry, WatchedItem,
};
use std::collections::{BTreeMap, BTreeSet};

/// Kotlin `LibrarySeriesTypes` (LibraryStatusTabs.kt).
pub const LIBRARY_SERIES_TYPES: [&str; 5] = ["series", "tv", "show", "tvshow", "anime"];

/// Ports `libraryItemKey(id, type)`: `"{type.lowercase().trim()}:{id.trim()}"`.
pub fn library_item_key(id: &str, media_type: &str) -> String {
    format!("{}:{}", media_type.trim().to_lowercase(), id.trim())
}

/// Ports `LibraryItem.withLocalStatus(existing)` (LibraryLocalState.kt).
pub fn with_local_status(item: &LibraryItem, existing: Option<&LibraryItem>) -> LibraryItem {
    if item.status.is_none() {
        if let Some(existing) = existing {
            let mut out = item.clone();
            out.status = existing.status;
            out.status_updated_at_epoch_ms = existing.status_updated_at_epoch_ms;
            return out;
        }
    }
    if item.status.is_none() || item.status_updated_at_epoch_ms == 0 {
        let mut out = item.clone();
        out.status = Some(item.effective_status());
        out.status_updated_at_epoch_ms = item.saved_at_epoch_ms;
        return out;
    }
    item.clone()
}

/// Ports `LibraryItem.withPreservedLocalStatus(localItem)` (reconciler).
pub fn with_preserved_local_status(
    item: &LibraryItem,
    local_item: Option<&LibraryItem>,
) -> LibraryItem {
    if item.status.is_none() {
        if let Some(local) = local_item {
            if local.status.is_some() {
                let mut out = item.clone();
                out.status = local.status;
                out.status_updated_at_epoch_ms = local.status_updated_at_epoch_ms;
                return out;
            }
        }
    }
    item.clone()
}

/// Ports `LibraryItem.withNewerStatusFrom(remoteItem)` (reconciler).
pub fn with_newer_status_from(
    item: &LibraryItem,
    remote_item: Option<&LibraryItem>,
) -> LibraryItem {
    let Some(remote) = remote_item else { return item.clone() };
    let Some(remote_status) = remote.status else {
        return item.clone();
    };
    if remote.status_updated_at_epoch_ms > item.status_updated_at_epoch_ms {
        let mut out = item.clone();
        out.status = Some(remote_status);
        out.status_updated_at_epoch_ms = remote.status_updated_at_epoch_ms;
        return out;
    }
    item.clone()
}

fn is_in_progress(entry: &WatchProgressEntry) -> bool {
    !entry.is_effectively_completed()
        && (entry.last_position_ms > 0
            || entry.normalized_progress_percent().unwrap_or(0.0) > 0.0)
}

fn status_change(
    item: &LibraryItem,
    progress: &[&WatchProgressEntry],
    watched: &[&WatchedItem],
    is_series_fully_watched: bool,
) -> Option<LibraryStatusChange> {
    // Kotlin: equals("movie", ignoreCase) without trim.
    let is_movie = item.media_type.eq_ignore_ascii_case("movie");
    if !is_movie
        && !LIBRARY_SERIES_TYPES.contains(&item.media_type.trim().to_lowercase().as_str())
    {
        return None;
    }

    let last_completed_at = watched
        .iter()
        .map(|w| w.marked_at_epoch_ms)
        .max()
        .unwrap_or(0)
        .max(
            progress
                .iter()
                .filter(|e| e.is_effectively_completed())
                .map(|e| e.last_updated_epoch_ms)
                .max()
                .unwrap_or(0),
        );
    let last_played_at = progress
        .iter()
        .filter(|e| is_in_progress(e))
        .map(|e| e.last_updated_epoch_ms)
        .max()
        .unwrap_or(0);
    let last_activity_at = last_completed_at.max(last_played_at);
    if last_activity_at <= 0 {
        return None;
    }

    let target = if is_movie {
        if last_completed_at >= last_played_at {
            Some(TrackingListStatus::Completed)
        } else {
            None
        }
    } else if is_series_fully_watched {
        Some(TrackingListStatus::Completed)
    } else {
        Some(TrackingListStatus::Watching)
    }?;
    if target == item.effective_status() {
        return None;
    }

    let status_updated_at = if last_activity_at > item.status_updated_at_epoch_ms {
        last_activity_at
    } else if last_activity_at == item.status_updated_at_epoch_ms
        && item.effective_status() == TrackingListStatus::Watching
        && target == TrackingListStatus::Completed
    {
        last_activity_at + 1
    } else {
        return None;
    };
    Some(LibraryStatusChange {
        content_id: item.id.clone(),
        content_type: item.media_type.clone(),
        status: target,
        status_updated_at_epoch_ms: status_updated_at,
    })
}

/// Ports `LibraryStatusRules.changes`.
pub fn library_status_changes(
    items: &[LibraryItem],
    progress: &[WatchProgressEntry],
    watched: &[WatchedItem],
    fully_watched_series_keys: &BTreeSet<String>,
) -> Vec<LibraryStatusChange> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut progress_by_id: BTreeMap<&str, Vec<&WatchProgressEntry>> = BTreeMap::new();
    for entry in progress {
        progress_by_id
            .entry(entry.parent_meta_id.as_str())
            .or_default()
            .push(entry);
    }
    let mut watched_by_id: BTreeMap<&str, Vec<&WatchedItem>> = BTreeMap::new();
    for item in watched {
        watched_by_id.entry(item.id.as_str()).or_default().push(item);
    }

    let mut changes = Vec::new();
    for item in items {
        let empty_progress: Vec<&WatchProgressEntry> = Vec::new();
        let empty_watched: Vec<&WatchedItem> = Vec::new();
        let item_progress = progress_by_id
            .get(item.id.as_str())
            .unwrap_or(&empty_progress);
        let item_watched = watched_by_id.get(item.id.as_str()).unwrap_or(&empty_watched);
        let is_series_fully_watched = watched_item_keys(&item.media_type, &item.id, None, None)
            .iter()
            .any(|key| fully_watched_series_keys.contains(key));
        if let Some(change) = status_change(
            item,
            item_progress,
            item_watched,
            is_series_fully_watched,
        ) {
            changes.push(change);
        }
    }
    changes
}

/// Ports `LibraryStatusRules.initialStatus`.
pub fn initial_status(
    item: &LibraryItem,
    progress: &[WatchProgressEntry],
    watched: &[WatchedItem],
    fully_watched_series_keys: &BTreeSet<String>,
) -> TrackingListStatus {
    let mut baseline = item.clone();
    baseline.status = None;
    baseline.status_updated_at_epoch_ms = 0;
    library_status_changes(
        std::slice::from_ref(&baseline),
        progress,
        watched,
        fully_watched_series_keys,
    )
    .first()
    .map(|change| change.status)
    .unwrap_or(TrackingListStatus::PlanToWatch)
}

/// Ports `LibrarySnapshotReconciliation`.
pub struct LibrarySnapshotReconciliation {
    pub items_by_key: BTreeMap<String, LibraryItem>,
    pub pending_upsert_keys_by_key: BTreeMap<String, LibrarySyncKey>,
    pub pending_delete_keys_by_key: BTreeMap<String, LibrarySyncKey>,
    pub preserved_local_items: bool,
}

/// Ports `reconcileLibrarySnapshot`.
pub fn reconcile_library_snapshot(
    server_items: &[LibraryItem],
    local_items_by_key: &BTreeMap<String, LibraryItem>,
    pending_upsert_keys_by_key: &BTreeMap<String, LibrarySyncKey>,
    pending_delete_keys_by_key: &BTreeMap<String, LibrarySyncKey>,
) -> LibrarySnapshotReconciliation {
    let mut server_items_by_key: BTreeMap<String, LibraryItem> = BTreeMap::new();
    for item in server_items {
        let key = library_item_key(&item.id, &item.media_type);
        let preserved = with_preserved_local_status(item, local_items_by_key.get(&key));
        server_items_by_key.insert(key, preserved);
    }
    let pending_upserts = pending_upsert_keys_by_key.clone();
    let pending_deletes = pending_delete_keys_by_key.clone();
    for key in pending_deletes.keys() {
        server_items_by_key.remove(key);
    }
    for key in pending_upserts.keys() {
        if let Some(local) = local_items_by_key.get(key) {
            let merged = with_newer_status_from(local, server_items_by_key.get(key));
            server_items_by_key.insert(key.clone(), merged);
        }
    }
    LibrarySnapshotReconciliation {
        preserved_local_items: !pending_upserts.is_empty() || !pending_deletes.is_empty(),
        items_by_key: server_items_by_key,
        pending_upsert_keys_by_key: pending_upserts,
        pending_delete_keys_by_key: pending_deletes,
    }
}

/// Ports `LibraryDeltaReconciliation`.
pub struct LibraryDeltaReconciliation {
    pub items_by_key: BTreeMap<String, LibraryItem>,
    pub changed: bool,
    pub cursor_event_id: i64,
}

/// Ports `reconcileLibraryDelta`.
pub fn reconcile_library_delta(
    events: &[LibraryDeltaEvent],
    current_items_by_key: &BTreeMap<String, LibraryItem>,
    pending_upsert_keys_by_key: &BTreeMap<String, LibrarySyncKey>,
    pending_delete_keys_by_key: &BTreeMap<String, LibrarySyncKey>,
    current_cursor_event_id: i64,
) -> LibraryDeltaReconciliation {
    let mut items = current_items_by_key.clone();

    let mut sorted_events: Vec<&LibraryDeltaEvent> = events.iter().collect();
    sorted_events.sort_by_key(|e| e.event_id);
    for event in sorted_events {
        let key = library_item_key(&event.item.id, &event.item.media_type);
        let operation = event.operation.trim().to_lowercase();
        if pending_delete_keys_by_key.contains_key(&key) {
            continue;
        }
        if pending_upsert_keys_by_key.contains_key(&key) {
            if operation == "upsert" {
                if let Some(current) = items.get(&key).cloned() {
                    let merged = with_newer_status_from(&current, Some(&event.item));
                    items.insert(key, merged);
                }
            }
            continue;
        }

        match operation.as_str() {
            "upsert" => {
                let preserved = with_preserved_local_status(&event.item, items.get(&key));
                items.insert(key, preserved);
            }
            "delete" => {
                items.remove(&key);
            }
            _ => {}
        }
    }

    let max_event_id = events.iter().map(|e| e.event_id).max();
    LibraryDeltaReconciliation {
        changed: items != *current_items_by_key,
        cursor_event_id: current_cursor_event_id.max(max_event_id.unwrap_or(current_cursor_event_id)),
        items_by_key: items,
    }
}
