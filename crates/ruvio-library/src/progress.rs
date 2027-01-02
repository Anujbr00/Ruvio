//! Watch-progress rules and identity. Ports
//! `features/watchprogress/WatchProgressRules.kt` and
//! `WatchProgressIdentity.kt`.

use crate::continuity::{
    continue_watching_progress_entries, resume_progress_for_series,
};
use crate::policies::is_series_like_watching_type;
use ruvio_models::{
    ProgressDeltaEvent, ProgressSyncRecord, StoredWatchProgressPayload, WatchProgressEntry,
    WatchingContentRef, WatchingProgressRecord, WATCH_PROGRESS_SOURCE_TRAKT_HISTORY,
    WATCH_PROGRESS_SOURCE_TRAKT_SHOW_PROGRESS,
};
use std::cmp::Ordering;
use std::collections::BTreeSet;

/// Kotlin `ContinueWatchingLimit` (= `DefaultContinueWatchingLimit`).
pub const CONTINUE_WATCHING_LIMIT: i64 = 20;
/// Kotlin `WatchProgressSnapshotConflictToleranceMs`.
pub const SNAPSHOT_CONFLICT_TOLERANCE_MS: i64 = 1_000;

/// Ports `shouldStoreWatchProgress` (delegates to the WatchingPolicies rule).
pub fn should_store_watch_progress(position_ms: i64, duration_ms: i64) -> bool {
    ruvio_models::should_store_progress(position_ms, duration_ms)
}

/// Ports `isWatchProgressComplete` (delegates to the WatchingPolicies rule).
pub fn is_watch_progress_complete(
    position_ms: i64,
    duration_ms: i64,
    is_ended: bool,
    completion_fraction: Option<f64>,
) -> bool {
    ruvio_models::is_watch_progress_complete(position_ms, duration_ms, is_ended, completion_fraction)
}

/// Ports `buildWatchProgressKey`.
pub fn build_watch_progress_key(
    content_id: &str,
    season_number: Option<i64>,
    episode_number: Option<i64>,
) -> String {
    match (season_number, episode_number) {
        (Some(s), Some(e)) => format!("{content_id}_s{s}e{e}"),
        _ => content_id.to_string(),
    }
}

/// Ports `WatchProgressEntry.resolvedProgressKey()`.
pub fn resolved_progress_key(entry: &WatchProgressEntry) -> String {
    match &entry.progress_key {
        Some(key) if !key.trim().is_empty() => key.clone(),
        _ => build_watch_progress_key(
            &entry.parent_meta_id,
            entry.season_number,
            entry.episode_number,
        ),
    }
}

/// Ports `WatchProgressEntry.withResolvedProgressKey()`.
pub fn with_resolved_progress_key(entry: &WatchProgressEntry) -> WatchProgressEntry {
    let resolved = resolved_progress_key(entry);
    match &entry.progress_key {
        Some(key) if *key == resolved => entry.clone(),
        _ => {
            let mut out = entry.clone();
            out.progress_key = Some(resolved);
            out
        }
    }
}

/// Ports `ProgressSyncRecord.resolvedProgressKey()`.
pub fn resolved_progress_key_for_record(record: &ProgressSyncRecord) -> String {
    if !record.progress_key.trim().is_empty() {
        record.progress_key.clone()
    } else {
        build_watch_progress_key(&record.content_id, record.season, record.episode)
    }
}

/// Ports `ProgressDeltaEvent.resolvedProgressKey()`.
pub fn resolved_progress_key_for_event(event: &ProgressDeltaEvent) -> String {
    if !event.progress_key.trim().is_empty() {
        event.progress_key.clone()
    } else {
        build_watch_progress_key(&event.content_id, event.season, event.episode)
    }
}

fn opt_str<'a>(value: &'a Option<String>) -> &'a str {
    value.as_deref().unwrap_or("")
}

/// The 25-key freshness comparator (Kotlin
/// `watchProgressEntryFreshnessComparator`, ascending). String
/// comparison is by Unicode scalar (Kotlin compares UTF-16 code
/// units; identical for BMP text). Strictly greater = fresher.
pub fn watch_progress_freshness_cmp(a: &WatchProgressEntry, b: &WatchProgressEntry) -> Ordering {
    a.last_updated_epoch_ms
        .cmp(&b.last_updated_epoch_ms)
        .then_with(|| a.last_position_ms.cmp(&b.last_position_ms))
        .then_with(|| a.duration_ms.cmp(&b.duration_ms))
        .then_with(|| a.video_id.cmp(&b.video_id))
        .then_with(|| a.parent_meta_id.cmp(&b.parent_meta_id))
        .then_with(|| a.content_type.cmp(&b.content_type))
        .then_with(|| {
            a.season_number
                .unwrap_or(i64::MIN)
                .cmp(&b.season_number.unwrap_or(i64::MIN))
        })
        .then_with(|| {
            a.episode_number
                .unwrap_or(i64::MIN)
                .cmp(&b.episode_number.unwrap_or(i64::MIN))
        })
        .then_with(|| a.is_completed.cmp(&b.is_completed))
        .then_with(|| {
            let ap = a
                .normalized_progress_percent()
                .unwrap_or(f64::NEG_INFINITY);
            let bp = b
                .normalized_progress_percent()
                .unwrap_or(f64::NEG_INFINITY);
            ap.total_cmp(&bp)
        })
        .then_with(|| a.source.cmp(&b.source))
        .then_with(|| a.parent_meta_type.cmp(&b.parent_meta_type))
        .then_with(|| a.title.cmp(&b.title))
        .then_with(|| opt_str(&a.logo).cmp(opt_str(&b.logo)))
        .then_with(|| opt_str(&a.poster).cmp(opt_str(&b.poster)))
        .then_with(|| opt_str(&a.background).cmp(opt_str(&b.background)))
        .then_with(|| opt_str(&a.episode_title).cmp(opt_str(&b.episode_title)))
        .then_with(|| opt_str(&a.episode_thumbnail).cmp(opt_str(&b.episode_thumbnail)))
        .then_with(|| opt_str(&a.provider_name).cmp(opt_str(&b.provider_name)))
        .then_with(|| opt_str(&a.provider_addon_id).cmp(opt_str(&b.provider_addon_id)))
        .then_with(|| opt_str(&a.last_stream_title).cmp(opt_str(&b.last_stream_title)))
        .then_with(|| opt_str(&a.last_stream_subtitle).cmp(opt_str(&b.last_stream_subtitle)))
        .then_with(|| opt_str(&a.pause_description).cmp(opt_str(&b.pause_description)))
        .then_with(|| opt_str(&a.last_source_url).cmp(opt_str(&b.last_source_url)))
        .then_with(|| opt_str(&a.progress_key).cmp(opt_str(&b.progress_key)))
}

/// Ports `isFresherThan`.
pub fn is_fresher_than(a: &WatchProgressEntry, b: &WatchProgressEntry) -> bool {
    watch_progress_freshness_cmp(a, b) == Ordering::Greater
}

/// Ports `newestByProgressKey`: one newest row per logical key, in
/// Kotlin LinkedHashMap (first-insertion) order.
pub fn newest_by_progress_key(entries: &[WatchProgressEntry]) -> Vec<WatchProgressEntry> {
    let mut result: Vec<WatchProgressEntry> = Vec::new();
    for raw in entries {
        let entry = with_resolved_progress_key(raw);
        let key = resolved_progress_key(&entry);
        match result.iter_mut().find(|e| resolved_progress_key(e) == key) {
            None => result.push(entry),
            Some(existing) => {
                if is_fresher_than(&entry, existing) {
                    *existing = entry;
                }
            }
        }
    }
    result
}

fn max_by_freshness<'a>(
    entries: impl Iterator<Item = &'a WatchProgressEntry>,
) -> Option<&'a WatchProgressEntry> {
    let mut best: Option<&WatchProgressEntry> = None;
    for entry in entries {
        match best {
            None => best = Some(entry),
            Some(cur) if watch_progress_freshness_cmp(entry, cur) == Ordering::Greater => {
                best = Some(entry)
            }
            _ => {}
        }
    }
    best
}

/// Ports `resolveIdentityForUpsert`.
pub fn resolve_identity_for_upsert(
    entries: &[WatchProgressEntry],
    candidate: &WatchProgressEntry,
) -> WatchProgressEntry {
    let logical: Vec<&WatchProgressEntry> = entries
        .iter()
        .filter(|e| {
            e.parent_meta_id == candidate.parent_meta_id
                && e.season_number == candidate.season_number
                && e.episode_number == candidate.episode_number
        })
        .collect();
    let existing = logical
        .iter()
        .copied()
        .filter(|e| e.video_id == candidate.video_id)
        .collect::<Vec<_>>();
    let chosen = max_by_freshness(existing.into_iter())
        .or_else(|| max_by_freshness(logical.into_iter()));
    let key = match chosen {
        Some(e) => resolved_progress_key(e),
        None => resolved_progress_key(candidate),
    };
    let mut out = candidate.clone();
    out.progress_key = Some(key);
    out
}

/// Ports `resolveProgressForVideo`. `None` filters mean "no constraint"
/// (Kotlin nullable parameters), mirroring the Kotlin semantics.
pub fn resolve_progress_for_video(
    entries: &[WatchProgressEntry],
    video_id: &str,
    parent_meta_id: Option<&str>,
    season_number: Option<i64>,
    episode_number: Option<i64>,
) -> Option<WatchProgressEntry> {
    let candidates: Vec<&WatchProgressEntry> = entries
        .iter()
        .filter(|e| e.video_id == video_id)
        .filter(|e| parent_meta_id.is_none() || parent_meta_id == Some(e.parent_meta_id.as_str()))
        .filter(|e| season_number.is_none() || season_number == e.season_number)
        .filter(|e| episode_number.is_none() || episode_number == e.episode_number)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let mut identities: Vec<(String, Option<i64>, Option<i64>)> = Vec::new();
    for e in &candidates {
        let identity = (e.parent_meta_id.clone(), e.season_number, e.episode_number);
        if !identities.contains(&identity) {
            identities.push(identity);
        }
    }
    if identities.len() > 1 {
        return None;
    }
    max_by_freshness(candidates.into_iter()).cloned()
}

/// Ports `WatchProgressIdentityReconciliation` result.
pub struct WatchProgressIdentityReconciliation {
    pub entries: Vec<WatchProgressEntry>,
    /// (legacy synthetic key → server opaque key), in encounter order.
    pub migrated_keys: Vec<(String, String)>,
}

/// Ports `reconcileLocalProgressKeysWithSnapshot`.
pub fn reconcile_local_progress_keys_with_snapshot(
    server_entries: &[ProgressSyncRecord],
    local_entries: &[WatchProgressEntry],
) -> WatchProgressIdentityReconciliation {
    let server_keys: BTreeSet<String> = server_entries
        .iter()
        .map(resolved_progress_key_for_record)
        .collect();
    // Logical identity → server key, only when unambiguous.
    let mut unique_server_key: Vec<((String, Option<i64>, Option<i64>), String)> = Vec::new();
    {
        let mut groups: Vec<((String, Option<i64>, Option<i64>), Vec<String>)> = Vec::new();
        for record in server_entries {
            let identity = (record.content_id.clone(), record.season, record.episode);
            let key = resolved_progress_key_for_record(record);
            match groups.iter_mut().find(|(id, _)| *id == identity) {
                Some((_, keys)) => {
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                None => groups.push((identity, vec![key])),
            }
        }
        for (identity, keys) in groups {
            if keys.len() == 1 {
                unique_server_key.push((identity, keys[0].clone()));
            }
        }
    }

    let mut migrations: Vec<(String, String)> = Vec::new();
    let mut reconciled = Vec::with_capacity(local_entries.len());
    for entry in local_entries {
        let local_key = resolved_progress_key(entry);
        if server_keys.contains(&local_key) {
            reconciled.push(entry.clone());
            continue;
        }
        let synthetic_key = build_watch_progress_key(
            &entry.parent_meta_id,
            entry.season_number,
            entry.episode_number,
        );
        let server_key = unique_server_key
            .iter()
            .find(|(identity, _)| {
                *identity == (entry.parent_meta_id.clone(), entry.season_number, entry.episode_number)
            })
            .map(|(_, key)| key.clone());
        if local_key == synthetic_key {
            if let Some(server_key) = server_key {
                if server_key != local_key {
                    if !migrations.iter().any(|(from, _)| *from == local_key) {
                        migrations.push((local_key.clone(), server_key.clone()));
                    }
                    let mut migrated = entry.clone();
                    migrated.progress_key = Some(server_key);
                    reconciled.push(migrated);
                    continue;
                }
            }
        }
        reconciled.push(entry.clone());
    }
    WatchProgressIdentityReconciliation {
        entries: reconciled,
        migrated_keys: migrations,
    }
}

/// Ports `WatchProgressEntry.toDomainProgressRecord()`.
pub fn to_domain_progress_record(entry: &WatchProgressEntry) -> WatchingProgressRecord {
    let entry = entry.normalized_completion();
    WatchingProgressRecord {
        content: WatchingContentRef {
            media_type: entry.parent_meta_type.clone(),
            id: entry.parent_meta_id.clone(),
        },
        video_id: entry.video_id.clone(),
        season_number: entry.season_number,
        episode_number: entry.episode_number,
        last_updated_epoch_ms: entry.last_updated_epoch_ms,
        last_position_ms: entry.last_position_ms,
        is_completed: entry.is_effectively_completed(),
        episode_title: entry.episode_title.clone(),
        episode_thumbnail: entry.episode_thumbnail.clone(),
        identity_key: resolved_progress_key(&entry),
    }
}

/// Ports `List<WatchProgressEntry>.resumeEntryForSeries(metaId)`.
pub fn resume_entry_for_series(
    entries: &[WatchProgressEntry],
    meta_id: &str,
) -> Option<WatchProgressEntry> {
    let candidates = newest_by_progress_key(entries);
    let normalized_meta_id = meta_id.trim();
    if normalized_meta_id.is_empty() {
        return None;
    }
    let content_candidates: Vec<&WatchProgressEntry> = candidates
        .iter()
        .filter(|e| e.parent_meta_id.trim() == normalized_meta_id)
        .collect();
    let seed = content_candidates.first()?;
    let has_series_candidate = content_candidates
        .iter()
        .any(|e| is_series_like_watching_type(Some(&e.parent_meta_type)));
    let requested_type = if has_series_candidate {
        "series"
    } else {
        seed.parent_meta_type.as_str()
    };

    let records: Vec<WatchingProgressRecord> = candidates.iter().map(to_domain_progress_record).collect();
    let record = resume_progress_for_series(
        &WatchingContentRef {
            media_type: requested_type.to_string(),
            id: normalized_meta_id.to_string(),
        },
        &records,
    )?;
    candidates
        .into_iter()
        .find(|entry| resolved_progress_key(entry) == record.identity_key)
}

/// Ports `shouldTreatAsInProgressForContinueWatching`.
pub fn should_treat_as_in_progress_for_continue_watching(entry: &WatchProgressEntry) -> bool {
    let entry = entry.normalized_completion();
    if entry.is_effectively_completed() {
        return false;
    }
    let has_started_playback = entry.last_position_ms > 0
        || entry.normalized_progress_percent().map(|p| p > 0.0).unwrap_or(false);
    if !has_started_playback {
        return false;
    }
    entry.source != WATCH_PROGRESS_SOURCE_TRAKT_HISTORY
        && entry.source != WATCH_PROGRESS_SOURCE_TRAKT_SHOW_PROGRESS
}

/// Ports `shouldUseAsCompletedSeedForContinueWatching`.
pub fn should_use_as_completed_seed_for_continue_watching(entry: &WatchProgressEntry) -> bool {
    let entry = entry.normalized_completion();
    if is_malformed_next_up_seed_content_id(Some(&entry.parent_meta_id)) {
        return false;
    }
    entry.is_effectively_completed()
}

/// Ports `List<WatchProgressEntry>.continueWatchingEntries(limit)`.
pub fn continue_watching_entries(
    entries: &[WatchProgressEntry],
    limit: i64,
) -> Vec<WatchProgressEntry> {
    let selection_source: Vec<WatchProgressEntry> = entries
        .iter()
        .filter(|entry| {
            entry.is_effectively_completed()
                || should_treat_as_in_progress_for_continue_watching(entry)
        })
        .cloned()
        .collect();
    let selection = newest_by_progress_key(&selection_source);
    let records: Vec<WatchingProgressRecord> =
        selection.iter().map(to_domain_progress_record).collect();
    let domain_entries = continue_watching_progress_entries(&records, limit, true);
    let identity_keys: BTreeSet<String> =
        domain_entries.iter().map(|r| r.identity_key.clone()).collect();
    let mut result: Vec<WatchProgressEntry> = selection
        .into_iter()
        .filter(|entry| identity_keys.contains(&resolved_progress_key(entry)))
        .filter(|entry| should_treat_as_in_progress_for_continue_watching(entry))
        .collect();
    // Kotlin sortedByDescending is stable.
    result.sort_by(|a, b| b.last_updated_epoch_ms.cmp(&a.last_updated_epoch_ms));
    result
}

/// Ports `shouldReplaceProgressSnapshotEntry`.
pub fn should_replace_progress_snapshot_entry(
    existing: &WatchProgressEntry,
    candidate: &WatchProgressEntry,
) -> bool {
    let normalized_existing = existing.normalized_completion();
    let normalized_candidate = candidate.normalized_completion();
    let existing_in_progress =
        should_treat_as_in_progress_for_continue_watching(&normalized_existing);
    let candidate_in_progress =
        should_treat_as_in_progress_for_continue_watching(&normalized_candidate);
    if existing_in_progress != candidate_in_progress {
        let (in_progress_entry, completed_entry) = if candidate_in_progress {
            (&normalized_candidate, &normalized_existing)
        } else {
            (&normalized_existing, &normalized_candidate)
        };
        let in_progress_is_current_enough = in_progress_entry.last_updated_epoch_ms
            >= completed_entry.last_updated_epoch_ms - SNAPSHOT_CONFLICT_TOLERANCE_MS;
        return if candidate_in_progress {
            in_progress_is_current_enough
        } else {
            !in_progress_is_current_enough
        };
    }
    normalized_candidate.last_updated_epoch_ms > normalized_existing.last_updated_epoch_ms
}

/// Ports `shouldCascadeCompletedProgressToWatchedHistory`.
pub fn should_cascade_completed_progress_to_watched_history(
    entry: &WatchProgressEntry,
    provider_owns_completed_history: bool,
) -> bool {
    !provider_owns_completed_history && entry.normalized_completion().is_completed
}

/// Ports `String?.isSeriesTypeForContinueWatching()` (series/tv only, no trim).
pub fn is_series_type_for_continue_watching(media_type: Option<&str>) -> bool {
    match media_type {
        Some(t) => t.eq_ignore_ascii_case("series") || t.eq_ignore_ascii_case("tv"),
        None => false,
    }
}

/// Ports `isMalformedNextUpSeedContentId`.
pub fn is_malformed_next_up_seed_content_id(content_id: Option<&str>) -> bool {
    let trimmed = content_id.map(|s| s.trim()).unwrap_or("");
    if trimmed.is_empty() {
        return true;
    }
    matches!(
        trimmed.to_lowercase().as_str(),
        "tmdb" | "imdb" | "trakt" | "tmdb:" | "imdb:" | "trakt:"
    )
}

/// Ports the decode-time migration in `WatchProgressCodec.decodePayload`:
/// normalize + resolve keys, keep newest per key, sort freshest-first,
/// and intersect dirty keys with surviving keys.
pub fn migrated_progress_payload(payload: &StoredWatchProgressPayload) -> StoredWatchProgressPayload {
    let migrated: Vec<WatchProgressEntry> = payload
        .entries
        .iter()
        .map(|e| with_resolved_progress_key(&e.normalized_completion()))
        .collect();
    let mut entries = newest_by_progress_key(&migrated);
    entries.sort_by(|a, b| watch_progress_freshness_cmp(b, a));
    let surviving_keys: BTreeSet<String> =
        entries.iter().map(resolved_progress_key).collect();
    StoredWatchProgressPayload {
        entries,
        last_successful_push_epoch_ms: payload.last_successful_push_epoch_ms,
        delta_cursor_event_id: payload.delta_cursor_event_id,
        delta_initialized: payload.delta_initialized,
        dirty_progress_keys: payload
            .dirty_progress_keys
            .iter()
            .filter(|k| surviving_keys.contains(*k))
            .cloned()
            .collect(),
        extra: payload.extra.clone(),
    }
}
