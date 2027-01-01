//! Watch-progress metadata projection. Ports
//! `features/watchprogress/WatchProgressMetadataProjection.kt`:
//! `WatchProgressMetadataKey` + `metadataKey()`,
//! `enrichWatchProgressEntry`, `needsRemoteMetadataEnrichment`,
//! and `ProviderProgressMetadataOverlay` (Phase 4 design §3.7).
//!
//! These are pure functions over caller-supplied values:
//! `MetaDetails` payloads are provided by the caller (the
//! details phase resolves them via TMDB/addon fetchers), and
//! `needs_remote_metadata_enrichment` is the gate later
//! resolver code checks before fetching. Nothing here does
//! I/O, reads a clock, or reaches for a singleton.

use std::collections::HashMap;
use std::sync::Mutex;

use ruvio_models::{MetaDetails, WatchProgressEntry, WatchProgressSource, WATCH_PROGRESS_SOURCE_LOCAL};

/// Ports `WatchProgressMetadataKey`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WatchProgressMetadataKey {
    pub meta_id: String,
    pub meta_type: String,
}

/// Ports `WatchProgressEntry.metadataKey()`: the parent meta
/// id/type, with a blank parent type falling back to the
/// entry's content type (untrimmed, as in Kotlin `ifBlank`).
pub fn metadata_key(entry: &WatchProgressEntry) -> WatchProgressMetadataKey {
    WatchProgressMetadataKey {
        meta_id: entry.parent_meta_id.clone(),
        meta_type: if entry.parent_meta_type.trim().is_empty() {
            entry.content_type.clone()
        } else {
            entry.parent_meta_type.clone()
        },
    }
}

fn non_blank(value: &str) -> bool {
    !value.trim().is_empty()
}

fn opt_non_blank(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|s| non_blank(s))
}

/// Ports `enrichWatchProgressEntry`: overlay display fields
/// from `meta` onto `current` without replacing progress
/// ownership (position/duration/percent/source/progressKey
/// are never touched). The episode video (matched on
/// season+episode when both are present) replaces `videoId`
/// only for non-local sources, and supplies episode title/
/// thumbnail/overview; the pause description falls back
/// episode overview → meta description → current. Blank meta
/// fields never overwrite.
pub fn enrich_watch_progress_entry(
    current: &WatchProgressEntry,
    meta: &MetaDetails,
) -> WatchProgressEntry {
    let episode_video = match (current.season_number, current.episode_number) {
        (Some(season), Some(episode)) => meta
            .videos
            .iter()
            .find(|video| video.season == Some(season) && video.episode == Some(episode)),
        _ => None,
    };

    let mut out = current.clone();

    if current.source != WATCH_PROGRESS_SOURCE_LOCAL {
        if let Some(video) = episode_video {
            if non_blank(&video.id) {
                out.video_id = video.id.clone();
            }
        }
    }
    if non_blank(&meta.name) {
        out.title = meta.name.clone();
    }
    if let Some(poster) = opt_non_blank(&meta.poster) {
        out.poster = Some(poster.to_string());
    }
    if let Some(background) = opt_non_blank(&meta.background) {
        out.background = Some(background.to_string());
    }
    if let Some(logo) = opt_non_blank(&meta.logo) {
        out.logo = Some(logo.to_string());
    }
    if let Some(video) = episode_video {
        if let Some(title) = opt_non_blank(&video.title) {
            out.episode_title = Some(title.to_string());
        }
        if let Some(thumbnail) = opt_non_blank(&video.thumbnail) {
            out.episode_thumbnail = Some(thumbnail.to_string());
        }
    }
    let pause_description = episode_video
        .and_then(|video| opt_non_blank(&video.overview))
        .or_else(|| opt_non_blank(&meta.description))
        .or_else(|| current.pause_description.as_deref());
    out.pause_description = pause_description.map(str::to_string);

    out
}

/// Ports `WatchProgressEntry.needsRemoteMetadataEnrichment()`:
/// blank title, title echoing the parent id
/// (case-insensitive), or missing poster/background means a
/// remote metadata fetch is worthwhile.
pub fn needs_remote_metadata_enrichment(entry: &WatchProgressEntry) -> bool {
    entry.title.trim().is_empty()
        || entry.title.to_lowercase() == entry.parent_meta_id.to_lowercase()
        || entry
            .poster
            .as_deref()
            .map_or(true, |poster| poster.trim().is_empty())
        || entry
            .background
            .as_deref()
            .map_or(true, |background| background.trim().is_empty())
}

#[derive(Default)]
struct OverlayInner {
    source: Option<WatchProgressSource>,
    metadata_by_key: HashMap<WatchProgressMetadataKey, MetaDetails>,
}

/// Ports `ProviderProgressMetadataOverlay`: a single-source
/// metadata cache. Switching source clears everything;
/// projection never crosses source boundaries.
#[derive(Default)]
pub struct ProviderProgressMetadataOverlay {
    inner: Mutex<OverlayInner>,
}

impl ProviderProgressMetadataOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.source = None;
        inner.metadata_by_key.clear();
    }

    /// Ports `put`: returns whether the stored metadata for
    /// `key` changed (a source switch always counts inserts
    /// as changes against the cleared map).
    pub fn put(
        &self,
        source: WatchProgressSource,
        key: WatchProgressMetadataKey,
        metadata: MetaDetails,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.source != Some(source) {
            inner.source = Some(source);
            inner.metadata_by_key.clear();
        }
        let previous = inner.metadata_by_key.insert(key, metadata.clone());
        previous.as_ref() != Some(&metadata)
    }

    /// Ports `project`: enrich entries whose metadata key is
    /// present for `source`; other-source overlays project
    /// entries unchanged.
    pub fn project(
        &self,
        source: WatchProgressSource,
        entries: &[WatchProgressEntry],
    ) -> Vec<WatchProgressEntry> {
        let metadata: HashMap<WatchProgressMetadataKey, MetaDetails> = {
            let inner = self.inner.lock().unwrap();
            if inner.source == Some(source) {
                inner.metadata_by_key.clone()
            } else {
                HashMap::new()
            }
        };
        if metadata.is_empty() {
            return entries.to_vec();
        }
        entries
            .iter()
            .map(|entry| match metadata.get(&metadata_key(entry)) {
                Some(meta) => enrich_watch_progress_entry(entry, meta),
                None => entry.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::{MetaVideo, WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK};

    fn entry(source: &str) -> WatchProgressEntry {
        WatchProgressEntry {
            content_type: "series".to_string(),
            parent_meta_id: "tt1234567".to_string(),
            parent_meta_type: "series".to_string(),
            video_id: "tt1234567:1:2".to_string(),
            title: "Simkl title".to_string(),
            logo: None,
            poster: Some("simkl-poster".to_string()),
            background: None,
            season_number: Some(1),
            episode_number: Some(2),
            episode_title: None,
            episode_thumbnail: None,
            last_position_ms: 40_000,
            duration_ms: 100_000,
            last_updated_epoch_ms: 500,
            provider_name: None,
            provider_addon_id: None,
            last_stream_title: None,
            last_stream_subtitle: None,
            pause_description: None,
            last_source_url: None,
            is_completed: false,
            progress_percent: Some(40.0),
            completion_fraction: None,
            source: source.to_string(),
            tracking_provider_id: None,
            tracking_provider_item_id: None,
            tracking_source_url: None,
            progress_key: Some("simkl-playback:10".to_string()),
            ..Default::default()
        }
    }

    fn metadata() -> MetaDetails {
        let mut meta = MetaDetails {
            id: "tt1234567".to_string(),
            media_type: "series".to_string(),
            name: "Addon title".to_string(),
            poster: Some("addon-poster".to_string()),
            background: Some("addon-background".to_string()),
            logo: Some("addon-logo".to_string()),
            description: Some("Show overview".to_string()),
            ..Default::default()
        };
        meta.videos = vec![MetaVideo {
            id: "tt1234567:1:2".to_string(),
            title: Some("Episode title".to_string()),
            released: None,
            available: true,
            overview: Some("Episode overview".to_string()),
            thumbnail: Some("episode-thumbnail".to_string()),
            season_poster: None,
            season: Some(1),
            episode: Some(2),
            runtime: None,
            rating: None,
            streams: vec![],
            imdb_id: None,
            imdb_season: None,
            imdb_episode: None,
            imdb_rating: None,
            trailers: vec![],
            links: vec![],
        }];
        meta
    }

    /// `WatchProgressMetadataProjectionTest`: provider
    /// metadata enriches display fields without replacing
    /// progress ownership.
    #[test]
    fn provider_metadata_enriches_display_fields_only() {
        let raw = entry(WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK);
        let overlay = ProviderProgressMetadataOverlay::new();
        assert!(overlay.put(
            WatchProgressSource::Simkl,
            metadata_key(&raw),
            metadata()
        ));

        let projected = overlay.project(WatchProgressSource::Simkl, &[raw.clone()]);
        let enriched = &projected[0];
        assert_eq!(enriched.title, "Addon title");
        assert_eq!(enriched.poster.as_deref(), Some("addon-poster"));
        assert_eq!(enriched.background.as_deref(), Some("addon-background"));
        assert_eq!(enriched.logo.as_deref(), Some("addon-logo"));
        assert_eq!(enriched.episode_title.as_deref(), Some("Episode title"));
        assert_eq!(
            enriched.episode_thumbnail.as_deref(),
            Some("episode-thumbnail")
        );
        assert_eq!(
            enriched.pause_description.as_deref(),
            Some("Episode overview")
        );
        assert_eq!(raw.progress_key, enriched.progress_key);
        assert_eq!(raw.progress_percent, enriched.progress_percent);
        assert_eq!(raw.last_position_ms, enriched.last_position_ms);
        assert_eq!(raw.source, enriched.source);
    }

    /// `WatchProgressMetadataProjectionTest`: metadata never
    /// crosses source boundaries.
    #[test]
    fn provider_metadata_never_crosses_sources() {
        let raw = entry(WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK);
        let overlay = ProviderProgressMetadataOverlay::new();
        overlay.put(WatchProgressSource::Simkl, metadata_key(&raw), metadata());

        let projected = overlay.project(WatchProgressSource::Trakt, &[raw.clone()]);
        assert_eq!(projected[0], raw);
        assert_eq!(projected[0].background, None);
        assert_eq!(projected[0].episode_thumbnail, None);
    }

    /// `metadataKey()`: blank parent type falls back to the
    /// content type.
    #[test]
    fn metadata_key_falls_back_to_content_type_when_parent_blank() {
        let mut raw = entry(WATCH_PROGRESS_SOURCE_LOCAL);
        raw.parent_meta_type = "  ".to_string();
        let key = metadata_key(&raw);
        assert_eq!(key.meta_id, "tt1234567");
        assert_eq!(key.meta_type, "series");
    }

    /// `enrichWatchProgressEntry`: local entries never get
    /// their videoId replaced; blank meta fields never
    /// overwrite; pause description falls back to the meta
    /// description when no episode video matches.
    #[test]
    fn enrich_respects_local_source_and_blank_fields() {
        let mut raw = entry(WATCH_PROGRESS_SOURCE_LOCAL);
        raw.video_id = "local-video".to_string();
        raw.poster = Some("keep-poster".to_string());
        let mut meta = metadata();
        meta.poster = Some("  ".to_string());
        meta.videos[0].id = "other-video".to_string();

        let enriched = enrich_watch_progress_entry(&raw, &meta);
        assert_eq!(enriched.video_id, "local-video");
        assert_eq!(enriched.poster.as_deref(), Some("keep-poster"));
        assert_eq!(enriched.episode_title.as_deref(), Some("Episode title"));

        // No episode match: pause description from meta.
        raw.season_number = None;
        raw.episode_number = None;
        let enriched = enrich_watch_progress_entry(&raw, &meta);
        assert_eq!(
            enriched.pause_description.as_deref(),
            Some("Show overview")
        );
        assert_eq!(enriched.episode_title, None);
    }

    /// Non-local videoId replacement with a blank episode id
    /// keeps the current videoId.
    #[test]
    fn enrich_keeps_video_id_when_episode_id_blank() {
        let raw = entry(WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK);
        let mut meta = metadata();
        meta.videos[0].id = " ".to_string();
        let enriched = enrich_watch_progress_entry(&raw, &meta);
        assert_eq!(enriched.video_id, raw.video_id);
    }

    /// `needsRemoteMetadataEnrichment` gate conditions.
    #[test]
    fn needs_remote_metadata_enrichment_conditions() {
        let mut raw = entry(WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK);
        raw.background = Some("bg".to_string());
        assert!(!needs_remote_metadata_enrichment(&raw));

        raw.title = " ".to_string();
        assert!(needs_remote_metadata_enrichment(&raw));

        raw.title = "TT1234567".to_string();
        assert!(needs_remote_metadata_enrichment(&raw));

        raw.title = "Real title".to_string();
        raw.poster = None;
        assert!(needs_remote_metadata_enrichment(&raw));

        raw.poster = Some("p".to_string());
        raw.background = Some("".to_string());
        assert!(needs_remote_metadata_enrichment(&raw));
    }

    /// Overlay `put` change reporting + source-switch clear.
    #[test]
    fn overlay_put_reports_changes_and_clears_on_source_switch() {
        let raw = entry(WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK);
        let overlay = ProviderProgressMetadataOverlay::new();
        let key = metadata_key(&raw);
        assert!(overlay.put(WatchProgressSource::Simkl, key.clone(), metadata()));
        assert!(!overlay.put(WatchProgressSource::Simkl, key.clone(), metadata()));

        let mut changed = metadata();
        changed.name = "New name".to_string();
        assert!(overlay.put(WatchProgressSource::Simkl, key.clone(), changed));

        // Source switch clears: the same metadata now counts
        // as a change (empty map), and Trakt projection works.
        assert!(overlay.put(WatchProgressSource::Trakt, key, metadata()));
        let projected = overlay.project(WatchProgressSource::Trakt, &[raw]);
        assert_eq!(projected[0].title, "Addon title");
    }
}
