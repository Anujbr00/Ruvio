//! Tolerant row decoding for sync RPC results.
//!
//! Phase 6b: decoders now mirror the Kotlin adapter mappings field
//! by field (SupabaseLibrarySyncAdapter `LibrarySyncItem.toLibraryItem`,
//! SupabaseWatchedSyncAdapter `WatchedSyncItem` + normalize,
//! SupabaseProgressSyncAdapter narrow records/events) while staying
//! tolerant of camelCase twins from snapshot payloads.
//!
//! The Kotlin adapters decode with `@SerialName` DTOs per RPC; column names
//! are snake_case on the wire. These decoders accept both snake_case and
//! camelCase keys so delta/full/pull payloads all decode uniformly.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

use ruvio_models::*;

fn rows(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(a) => a.clone(),
        Value::Object(o) => {
            for key in ["items", "rows", "data", "entries"] {
                if let Some(arr) = o.get(key).and_then(|v| v.as_array()) {
                    return arr.clone();
                }
            }
            vec![value.clone()]
        }
        _ => Vec::new(),
    }
}

fn field<'a>(o: &'a Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|n| o.get(*n))
}

fn g_str(o: &Map<String, Value>, names: &[&str]) -> Option<String> {
    field(o, names).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn g_i64(o: &Map<String, Value>, names: &[&str]) -> Option<i64> {
    field(o, names).and_then(|v| match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    })
}

fn g_f64(o: &Map<String, Value>, names: &[&str]) -> Option<f64> {
    field(o, names).and_then(|v| v.as_f64())
}

fn g_bool(o: &Map<String, Value>, names: &[&str]) -> bool {
    field(o, names).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn g_str_list(o: &Map<String, Value>, names: &[&str]) -> Vec<String> {
    match field(o, names) {
        Some(Value::Array(arr)) => arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn g_str_set(o: &Map<String, Value>, names: &[&str]) -> BTreeSet<String> {
    g_str_list(o, names).into_iter().collect()
}

fn g_i64_map(o: &Map<String, Value>, names: &[&str]) -> BTreeMap<String, i64> {
    match field(o, names) {
        Some(Value::Object(m)) => m
            .iter()
            .filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n)))
            .collect(),
        _ => BTreeMap::new(),
    }
}

fn attribution(o: &Map<String, Value>) -> TrackingAttribution {
    TrackingAttribution {
        provider_id: g_str(o, &["tracking_provider_id", "trackingProviderId", "provider_id"]),
        provider_item_id: g_str(o, &["tracking_provider_item_id", "trackingProviderItemId"]),
        source_url: g_str(o, &["tracking_source_url", "trackingSourceUrl"]),
    }
}

pub fn decode_cursor(value: &Value) -> i64 {
    match value {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::Array(a) => a.first().map(decode_cursor).unwrap_or(0),
        Value::Object(o) => {
            for key in ["cursor", "event_id", "max_event_id", "p_cursor", "next_cursor"] {
                if let Some(v) = o.get(key) {
                    if let Some(n) = v.as_i64() {
                        return n;
                    }
                }
            }
            0
        }
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub fn decode_library_rows(value: &Value) -> Vec<LibraryItem> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .map(|o| {
            // Sync payloads nest the item under `item`.
            if let Some(inner) = o.get("item").and_then(|v| v.as_object()) {
                return decode_library_item(inner);
            }
            decode_library_item(o)
        })
        .collect()
}

fn decode_library_item(o: &Map<String, Value>) -> LibraryItem {
    LibraryItem {
        extra: Default::default(),
        id: g_str(o, &["id", "content_id"]).unwrap_or_default(),
        media_type: g_str(o, &["type", "content_type"]).unwrap_or_default(),
        name: g_str(o, &["name", "title"]).unwrap_or_default(),
        poster: g_str(o, &["poster"]),
        // Kotlin wire field is `background` (mapped to LibraryItem.banner).
        banner: g_str(o, &["background", "banner"]),
        logo: g_str(o, &["logo"]),
        description: g_str(o, &["description"]),
        release_info: g_str(o, &["release_info", "releaseInfo"]),
        // Kotlin wire is Float; LibraryItem.imdbRating is its String form.
        imdb_rating: g_str(o, &["imdb_rating", "imdbRating"]).or_else(|| {
            field(o, &["imdb_rating", "imdbRating"])
                .filter(|v| v.is_number())
                .map(|v| v.to_string())
        }),
        genres: g_str_list(o, &["genres"]),
        // Kotlin `toPosterShape()`: trim+uppercase, LANDSCAPE/SQUARE else POSTER.
        poster_shape: match g_str(o, &["poster_shape", "posterShape"])
            .map(|s| s.trim().to_ascii_uppercase())
            .as_deref()
        {
            Some("SQUARE") => PosterShape::Square,
            Some("LANDSCAPE") => PosterShape::Landscape,
            _ => PosterShape::Poster,
        },
        addon_base_url: g_str(o, &["addon_base_url", "addonBaseUrl"]),
        list_keys: g_str_set(o, &["list_keys", "listKeys"]),
        trakt_rank: g_i64(o, &["trakt_rank", "traktRank"]),
        list_ranks: g_i64_map(o, &["list_ranks", "listRanks"]),
        imdb_id: g_str(o, &["imdb_id", "imdbId"]),
        tmdb_id: g_i64(o, &["tmdb_id", "tmdbId"]),
        trakt_id: g_i64(o, &["trakt_id", "traktId"]),
        media_category: g_str(o, &["media_category", "mediaCategory"]),
        raw_poster_url: g_str(o, &["raw_poster_url", "rawPosterUrl"]),
        landscape_poster: g_str(o, &["landscape_poster", "landscapePoster"]),
        tracking_provider_id: attribution(o).provider_id,
        tracking_provider_item_id: attribution(o).provider_item_id,
        tracking_source_url: attribution(o).source_url,
        // Kotlin wire name is `added_at` (LibrarySyncItem.addedAt).
        saved_at_epoch_ms: g_i64(o, &["added_at", "saved_at_epoch_ms", "savedAtEpochMs", "saved_at"]).unwrap_or(0),
        status: g_str(o, &["status"]).and_then(|s| TrackingListStatus::from_wire_value(Some(&s))),
        status_updated_at_epoch_ms: g_i64(o, &["status_updated_at", "statusUpdatedAt"]).unwrap_or(0),
    }
}

pub fn decode_watched_rows(value: &Value) -> Vec<WatchedItem> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .map(|o| {
            let inner = o.get("item").and_then(|v| v.as_object()).unwrap_or(o);
            WatchedItem {
                extra: Default::default(),
                id: g_str(inner, &["id", "content_id"]).unwrap_or_default(),
                media_type: g_str(inner, &["type", "content_type"]).unwrap_or_default(),
                name: g_str(inner, &["name", "title"]).unwrap_or_default(),
                poster: g_str(inner, &["poster"]),
                release_info: g_str(inner, &["release_info", "releaseInfo"]),
                season: g_i64(inner, &["season"]),
                episode: g_i64(inner, &["episode"]),
                video_id: g_str(inner, &["video_id", "videoId"]),
                tracking_provider_id: attribution(inner).provider_id,
                tracking_provider_item_id: attribution(inner).provider_item_id,
                tracking_source_url: attribution(inner).source_url,
                marked_at_epoch_ms: ruvio_library::watched::normalize_watched_marked_at(
                    g_i64(inner, &["marked_at_epoch_ms", "markedAtEpochMs", "marked_at", "watched_at"])
                        .unwrap_or(0),
                ),
            }
        })
        .collect()
}

pub fn decode_progress_rows(value: &Value) -> Vec<WatchProgressEntry> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .map(|o| {
            let inner = o.get("entry").and_then(|v| v.as_object()).unwrap_or(o);
            WatchProgressEntry {
                extra: Default::default(),
                last_source_url: g_str(inner, &["last_source_url", "lastSourceUrl"]),
                content_type: g_str(inner, &["content_type", "contentType"]).unwrap_or_default(),
                parent_meta_id: g_str(inner, &["parent_meta_id", "parentMetaId"]).unwrap_or_default(),
                parent_meta_type: g_str(inner, &["parent_meta_type", "parentMetaType"]).unwrap_or_default(),
                video_id: g_str(inner, &["video_id", "videoId"]).unwrap_or_default(),
                title: g_str(inner, &["title"]).unwrap_or_default(),
                logo: g_str(inner, &["logo"]),
                poster: g_str(inner, &["poster"]),
                background: g_str(inner, &["background"]),
                season_number: g_i64(inner, &["season_number", "seasonNumber", "season"]),
                episode_number: g_i64(inner, &["episode_number", "episodeNumber", "episode"]),
                episode_title: g_str(inner, &["episode_title", "episodeTitle"]),
                episode_thumbnail: g_str(inner, &["episode_thumbnail", "episodeThumbnail"]),
                last_position_ms: g_i64(inner, &["last_position_ms", "lastPositionMs"]).unwrap_or(0),
                duration_ms: g_i64(inner, &["duration_ms", "durationMs"]).unwrap_or(0),
                last_updated_epoch_ms: g_i64(inner, &["last_updated_epoch_ms", "lastUpdatedEpochMs", "last_watched_at"]).unwrap_or(0),
                provider_name: g_str(inner, &["provider_name", "providerName"]),
                provider_addon_id: g_str(inner, &["provider_addon_id", "providerAddonId"]),
                last_stream_title: g_str(inner, &["last_stream_title", "lastStreamTitle"]),
                last_stream_subtitle: g_str(inner, &["last_stream_subtitle", "lastStreamSubtitle"]),
                pause_description: g_str(inner, &["pause_description", "pauseDescription"]),
                is_completed: g_bool(inner, &["is_completed", "isCompleted", "completed"]),
                progress_percent: g_f64(inner, &["progress_percent", "progressPercent", "progress"]),
                completion_fraction: g_f64(inner, &["completion_fraction", "completionFraction"]),
                source: g_str(inner, &["source"]).unwrap_or_else(|| WATCH_PROGRESS_SOURCE_LOCAL.to_string()),
                tracking_provider_id: attribution(inner).provider_id,
                tracking_provider_item_id: attribution(inner).provider_item_id,
                tracking_source_url: attribution(inner).source_url,
                progress_key: g_str(inner, &["progress_key", "progressKey"]),
                excluded_next_up_seasons: g_str_list(inner, &["excluded_next_up_seasons", "excludedNextUpSeasons"])
                    .iter()
                    .filter_map(|s| s.parse::<i64>().ok())
                    .collect(),
            }
        })
        .collect()
}

pub fn decode_credentials(value: &Value) -> Vec<(String, String)> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .filter_map(|o| {
            let provider = g_str(o, &["provider"])?;
            let credential_json = g_str(o, &["credential_json", "credentialJson", "value"])
                .or_else(|| o.get("credential").map(|v| v.to_string()))?;
            Some((provider, credential_json))
        })
        .collect()
}

// ---------- Delta events + narrow progress records (phase 6b) ----------
//
// Wire shapes per the Kotlin adapters' delta DTOs:
// - LibraryDeltaSyncItem {event_id, operation, ...LibrarySyncItem fields}
// - WatchedDeltaSyncItem {event_id, operation, content_id, content_type,
//   title, season, episode, watched_at}
// - WatchProgressDeltaSyncEntry {event_id, operation, progress_key,
//   content_id, content_type, video_id, season, episode, position,
//   duration, last_watched}
// - WatchProgressSyncEntry (snapshot) = delta entry minus event fields.

/// Decode `sync_pull_library_delta` events (operation preserved;
/// the engine applies them via `reconcile_library_delta`).
pub fn decode_library_delta_events(value: &Value) -> Vec<LibraryDeltaEvent> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .map(|o| {
            let event_id = g_i64(o, &["event_id", "eventId"]).unwrap_or(0);
            let operation = g_str(o, &["operation"]).unwrap_or_default();
            // Delta rows carry the item fields inline (Kotlin DTO);
            // tolerate a nested `item` object too.
            let item = match o.get("item").and_then(|v| v.as_object()) {
                Some(inner) => decode_library_item(inner),
                None => decode_library_item(o),
            };
            LibraryDeltaEvent { event_id, operation, item }
        })
        .collect()
}

/// Decode `sync_pull_watched_items_delta` events.
pub fn decode_watched_delta_events(value: &Value) -> Vec<WatchedDeltaEvent> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .map(|o| WatchedDeltaEvent {
            event_id: g_i64(o, &["event_id", "eventId"]).unwrap_or(0),
            operation: g_str(o, &["operation"]).unwrap_or_default(),
            content_id: g_str(o, &["content_id", "contentId", "id"]).unwrap_or_default(),
            content_type: g_str(o, &["content_type", "contentType", "type"]).unwrap_or_default(),
            title: g_str(o, &["title", "name"]).unwrap_or_default(),
            season: g_i64(o, &["season"]),
            episode: g_i64(o, &["episode"]),
            watched_at: ruvio_library::watched::normalize_watched_marked_at(
                g_i64(o, &["watched_at", "watchedAt", "marked_at"]).unwrap_or(0),
            ),
        })
        .collect()
}

/// Decode `sync_pull_watch_progress_delta` events.
pub fn decode_progress_delta_events(value: &Value) -> Vec<ProgressDeltaEvent> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .map(|o| ProgressDeltaEvent {
            event_id: g_i64(o, &["event_id", "eventId"]).unwrap_or(0),
            operation: g_str(o, &["operation"]).unwrap_or_default(),
            progress_key: g_str(o, &["progress_key", "progressKey"]).unwrap_or_default(),
            content_id: g_str(o, &["content_id", "contentId", "parent_meta_id", "parentMetaId"])
                .unwrap_or_default(),
            content_type: g_str(o, &["content_type", "contentType"]).unwrap_or_default(),
            video_id: g_str(o, &["video_id", "videoId"]).unwrap_or_default(),
            season: g_i64(o, &["season", "season_number", "seasonNumber"]),
            episode: g_i64(o, &["episode", "episode_number", "episodeNumber"]),
            position: g_i64(o, &["position", "last_position_ms", "lastPositionMs"]).unwrap_or(0),
            duration: g_i64(o, &["duration", "duration_ms", "durationMs"]).unwrap_or(0),
            last_watched: g_i64(o, &["last_watched", "lastWatched", "last_updated_epoch_ms", "lastUpdatedEpochMs"])
                .unwrap_or(0),
        })
        .collect()
}

/// Decode `sync_pull_watch_progress` snapshot rows into the narrow
/// sync records (Kotlin `ProgressSyncRecord`).
pub fn decode_progress_records(value: &Value) -> Vec<ProgressSyncRecord> {
    rows(value)
        .iter()
        .filter_map(|r| r.as_object())
        .map(|o| {
            let inner = o.get("entry").and_then(|v| v.as_object()).unwrap_or(o);
            ProgressSyncRecord {
                content_id: g_str(inner, &["content_id", "contentId", "parent_meta_id", "parentMetaId"])
                    .unwrap_or_default(),
                content_type: g_str(inner, &["content_type", "contentType"]).unwrap_or_default(),
                video_id: g_str(inner, &["video_id", "videoId"]).unwrap_or_default(),
                season: g_i64(inner, &["season", "season_number", "seasonNumber"]),
                episode: g_i64(inner, &["episode", "episode_number", "episodeNumber"]),
                position: g_i64(inner, &["position", "last_position_ms", "lastPositionMs"]).unwrap_or(0),
                duration: g_i64(inner, &["duration", "duration_ms", "durationMs"]).unwrap_or(0),
                last_watched: g_i64(inner, &["last_watched", "lastWatched", "last_updated_epoch_ms", "lastUpdatedEpochMs"])
                    .unwrap_or(0),
                progress_key: g_str(inner, &["progress_key", "progressKey"]).unwrap_or_default(),
            }
        })
        .collect()
}
