//! Watched-item key/alias/timestamp rules. Ports the pure helpers in
//! `features/watched/WatchedModels.kt`.

use crate::release_dates::parse_zoned_iso_datetime_to_epoch_ms;
use ruvio_models::WatchedItem;

const COMPACT_TIMESTAMP_MIN: i64 = 19_000_101_000_000;
const COMPACT_TIMESTAMP_MAX: i64 = 29_991_231_235_959;

/// Ports `normalizeWatchedMarkedAtEpochMs`: legacy compact
/// `yyyyMMddHHmmss` timestamps (e.g. from Trakt history) are converted
/// to epoch ms; anything out of range or invalid is returned unchanged.
pub fn normalize_watched_marked_at(value: i64) -> i64 {
    if !(COMPACT_TIMESTAMP_MIN..=COMPACT_TIMESTAMP_MAX).contains(&value) {
        return value;
    }
    let raw = format!("{value:014}");
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        raw.get(range).and_then(|s| s.parse().ok())
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(0..4),
        digits(4..6),
        digits(6..8),
        digits(8..10),
        digits(10..12),
        digits(12..14),
    ) else {
        return value;
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return value;
    }
    let iso = format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    );
    parse_zoned_iso_datetime_to_epoch_ms(&iso).unwrap_or(value)
}

/// Ports `WatchedItem.normalizedMarkedAt()`.
pub fn normalized_marked_at(item: &WatchedItem) -> WatchedItem {
    let normalized = normalize_watched_marked_at(item.marked_at_epoch_ms);
    if normalized == item.marked_at_epoch_ms {
        item.clone()
    } else {
        let mut out = item.clone();
        out.marked_at_epoch_ms = normalized;
        out
    }
}

/// Ports `watchedItemTypeAliases` (order preserved; the fallback keeps
/// the trimmed original casing, exactly like Kotlin).
pub fn watched_item_type_aliases(media_type: &str) -> Vec<String> {
    match media_type.trim().to_lowercase().as_str() {
        "movie" | "film" => vec!["movie".to_string(), "film".to_string()],
        "series" | "show" | "tv" | "tvshow" | "anime" => vec![
            "series".to_string(),
            "show".to_string(),
            "tv".to_string(),
            "tvshow".to_string(),
            "anime".to_string(),
        ],
        _ => vec![media_type.trim().to_string()],
    }
}

/// Ports `watchedItemKeys`: one `type:id:s:e` key per alias, in alias order.
pub fn watched_item_keys(
    media_type: &str,
    id: &str,
    season: Option<i64>,
    episode: Option<i64>,
) -> Vec<String> {
    watched_item_type_aliases(media_type)
        .iter()
        .map(|alias| ruvio_models::watched_key(alias, id, season, episode))
        .collect()
}

/// Ports `watchedItemKey`.
pub fn watched_item_key(
    media_type: &str,
    id: &str,
    season: Option<i64>,
    episode: Option<i64>,
) -> String {
    ruvio_models::watched_key(media_type, id, season, episode)
}

use crate::policies;
use crate::release_dates::ReleaseContext;
use ruvio_models::{
    MetaDetails, MetaPreview, MetaVideo, StoredWatchedAliasGroup, StoredWatchedItemEntry,
    StoredWatchedItemGroup, WatchingContentRef, WatchingReleasedEpisode, WatchProgressSource,
};
use std::collections::{BTreeMap, BTreeSet};

// ---------- tracker-history sync flag (WatchedRepository.kt) ----------

/// Ports `WatchedTrackerHistorySync`: whether a watched mark may be
/// mirrored to connected trackers (Trakt/SimKL history). Carried on
/// every mark; the actual mirroring is sync-phase work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchedTrackerHistorySync {
    Mirror,
    Skip,
}

/// Ports `shouldMirrorWatchedMarkToTrackers`.
pub fn should_mirror_watched_mark_to_trackers(
    sync: WatchedTrackerHistorySync,
    has_connected_tracker: bool,
) -> bool {
    sync == WatchedTrackerHistorySync::Mirror && has_connected_tracker
}

/// Ports `watchedItemsForSource`: the Nuvio source sees only Nuvio
/// items; a provider source sees only that provider's items
/// (snapshots never leak across sources).
pub fn watched_items_for_source(
    source: WatchProgressSource,
    nuvio_items: &[WatchedItem],
    provider_items: &BTreeMap<String, Vec<WatchedItem>>,
) -> Vec<WatchedItem> {
    match source.provider_id() {
        Some(provider_id) => provider_items
            .get(provider_id)
            .cloned()
            .unwrap_or_default(),
        None => nuvio_items.to_vec(),
    }
}

// ---------- snapshot merge / push acknowledgement (WatchedRepository.kt) ----------

/// Ports `WatchedSnapshotMerge`.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchedSnapshotMerge {
    pub items: BTreeMap<String, WatchedItem>,
    pub dirty_keys: BTreeSet<String>,
}

fn normalized_by_key(items: &[WatchedItem]) -> BTreeMap<String, WatchedItem> {
    let mut out: BTreeMap<String, WatchedItem> = BTreeMap::new();
    for item in items {
        let item = normalized_marked_at(item);
        out.insert(
            watched_item_key(&item.media_type, &item.id, item.season, item.episode),
            item,
        );
    }
    out
}

/// Ports `mergeWatchedSnapshot`: server rows win unless the key is
/// locally dirty with a strictly newer local timestamp (provider
/// snapshots acknowledge dirt by mere presence instead).
pub fn merge_watched_snapshot(
    server_items: &[WatchedItem],
    local_items: &[WatchedItem],
    dirty_keys: &BTreeSet<String>,
    acknowledge_dirty_by_presence: bool,
) -> WatchedSnapshotMerge {
    let mut remote_by_key = normalized_by_key(server_items);
    let local_by_key = normalized_by_key(local_items);
    let mut remaining_dirty_keys: BTreeSet<String> =
        dirty_keys.iter().filter(|k| local_by_key.contains_key(*k)).cloned().collect();
    for key in remaining_dirty_keys.clone() {
        let local_item = local_by_key.get(&key).expect("dirty∩local").clone();
        match remote_by_key.get(&key) {
            None => {
                remote_by_key.insert(key, local_item);
            }
            Some(remote_item) => {
                if acknowledge_dirty_by_presence
                    || remote_item.marked_at_epoch_ms >= local_item.marked_at_epoch_ms
                {
                    remaining_dirty_keys.remove(&key);
                } else {
                    remote_by_key.insert(key, local_item);
                }
            }
        }
    }
    WatchedSnapshotMerge {
        items: remote_by_key,
        dirty_keys: remaining_dirty_keys,
    }
}

/// Ports `acknowledgeSuccessfulWatchedPush`: a pushed key stops being
/// dirty unless the stored row was re-marked after the push.
pub fn acknowledge_successful_watched_push(
    current_items: &BTreeMap<String, WatchedItem>,
    dirty_keys: &BTreeSet<String>,
    pushed_items: &[WatchedItem],
) -> BTreeSet<String> {
    let mut remaining = dirty_keys.clone();
    for pushed in pushed_items {
        let pushed = normalized_marked_at(pushed);
        let key = watched_item_key(
            &pushed.media_type,
            &pushed.id,
            pushed.season,
            pushed.episode,
        );
        let current = current_items.get(&key).map(normalized_marked_at);
        let acknowledged = match &current {
            None => true,
            Some(current) => current.marked_at_epoch_ms <= pushed.marked_at_epoch_ms,
        };
        if acknowledged {
            remaining.remove(&key);
        }
    }
    remaining
}

// ---------- payload size guard (WatchedRepository.kt) ----------

/// Ports `maxRestorableWatchedPayloadChars` (4 Mi chars).
pub const MAX_RESTORABLE_WATCHED_PAYLOAD_CHARS: usize = 4 * 1024 * 1024;

/// Ports `shouldRestoreWatchedPayload`.
pub fn should_restore_watched_payload(payload_length: usize) -> bool {
    payload_length <= MAX_RESTORABLE_WATCHED_PAYLOAD_CHARS
}

// ---------- provider compaction codec (StoredWatchedPayload.kt) ----------

type ProviderGroupKey = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Ports `compactProviderWatchedItems`.
pub fn compact_provider_watched_items(
    items: &[WatchedItem],
) -> Vec<StoredWatchedItemGroup> {
    let mut grouped: BTreeMap<ProviderGroupKey, Vec<StoredWatchedItemEntry>> = BTreeMap::new();
    for item in items {
        let key: ProviderGroupKey = (
            item.id.clone(),
            item.media_type.clone(),
            item.name.clone(),
            item.poster.clone(),
            item.release_info.clone(),
            item.tracking_provider_id.clone(),
            item.tracking_provider_item_id.clone(),
            item.tracking_source_url.clone(),
        );
        grouped.entry(key).or_default().push(StoredWatchedItemEntry {
            season: item.season,
            episode: item.episode,
            video_id: item.video_id.clone(),
            marked_at_epoch_ms: item.marked_at_epoch_ms,
            ..Default::default()
        });
    }
    let mut groups: Vec<StoredWatchedItemGroup> = grouped
        .into_iter()
        .map(|(key, mut entries)| {
            entries.sort_by(|a, b| {
                (a.season.unwrap_or(-1), a.episode.unwrap_or(-1), a.video_id.clone().unwrap_or_default(), a.marked_at_epoch_ms)
                    .cmp(&(b.season.unwrap_or(-1), b.episode.unwrap_or(-1), b.video_id.clone().unwrap_or_default(), b.marked_at_epoch_ms))
            });
            let (id, media_type, name, poster, release_info, tpid, tpiid, turl) = key;
            StoredWatchedItemGroup {
                id,
                media_type,
                name,
                poster,
                release_info,
                tracking_provider_id: tpid,
                tracking_provider_item_id: tpiid,
                tracking_source_url: turl,
                entries,
                ..Default::default()
            }
        })
        .collect();
    groups.sort_by(|a, b| {
        (&a.media_type, &a.id, &a.name).cmp(&(&b.media_type, &b.id, &b.name))
    });
    groups
}

/// Ports `expandProviderWatchedItems`.
pub fn expand_provider_watched_items(groups: &[StoredWatchedItemGroup]) -> Vec<WatchedItem> {
    let mut out = Vec::new();
    for group in groups {
        for entry in &group.entries {
            out.push(WatchedItem {
                id: group.id.clone(),
                media_type: group.media_type.clone(),
                name: group.name.clone(),
                poster: group.poster.clone(),
                release_info: group.release_info.clone(),
                season: entry.season,
                episode: entry.episode,
                video_id: entry.video_id.clone(),
                tracking_provider_id: group.tracking_provider_id.clone(),
                tracking_provider_item_id: group.tracking_provider_item_id.clone(),
                tracking_source_url: group.tracking_source_url.clone(),
                marked_at_epoch_ms: entry.marked_at_epoch_ms,
                ..Default::default()
            });
        }
    }
    out
}

/// Ports `parseStoredWatchedKey` (`type:id:season:episode`, ≥4 parts).
pub fn parse_stored_watched_key(key: &str) -> Option<(String, String, i64, i64)> {
    let episode_sep = key.rfind(':')?;
    if episode_sep == 0 {
        return None;
    }
    let season_sep = key[..episode_sep].rfind(':')?;
    if season_sep == 0 {
        return None;
    }
    let type_sep = key.find(':')?;
    if type_sep == 0 || type_sep >= season_sep {
        return None;
    }
    let media_type = key.get(..type_sep)?;
    let id = key.get(type_sep + 1..season_sep)?;
    let season: i64 = key.get(season_sep + 1..episode_sep)?.parse().ok()?;
    let episode: i64 = key.get(episode_sep + 1..)?.parse().ok()?;
    if id.trim().is_empty() {
        return None;
    }
    Some((
        media_type.to_string(),
        id.to_string(),
        season,
        episode,
    ))
}

/// Ports `compactExtraWatchedKeys`.
pub fn compact_extra_watched_keys(
    keys: &BTreeSet<String>,
) -> Vec<StoredWatchedAliasGroup> {
    // (type, id) -> season -> episodes
    let mut seasons_by_content: BTreeMap<(String, String), BTreeMap<i64, BTreeSet<i64>>> =
        BTreeMap::new();
    for key in keys {
        let Some((media_type, id, season, episode)) = parse_stored_watched_key(key) else {
            continue;
        };
        seasons_by_content
            .entry((media_type, id))
            .or_default()
            .entry(season)
            .or_default()
            .insert(episode);
    }
    // signature (type, normalized seasons) -> ids
    let mut ids_by_signature: BTreeMap<(String, Vec<(i64, Vec<i64>)>), BTreeSet<String>> =
        BTreeMap::new();
    for ((media_type, id), seasons) in seasons_by_content {
        let normalized: Vec<(i64, Vec<i64>)> = seasons
            .into_iter()
            .map(|(season, episodes)| (season, episodes.into_iter().collect()))
            .collect();
        ids_by_signature
            .entry((media_type, normalized))
            .or_default()
            .insert(id);
    }
    let mut groups: Vec<StoredWatchedAliasGroup> = ids_by_signature
        .into_iter()
        .map(|((media_type, seasons), ids)| StoredWatchedAliasGroup {
            media_type,
            ids: ids.into_iter().collect(),
            seasons: seasons.into_iter().collect(),
            ..Default::default()
        })
        .collect();
    groups.sort_by(|a, b| {
        (a.media_type.clone(), a.ids.first().cloned().unwrap_or_default())
            .cmp(&(b.media_type.clone(), b.ids.first().cloned().unwrap_or_default()))
    });
    groups
}

/// Ports `expandExtraWatchedKeys` (-1 coordinates become absent).
pub fn expand_extra_watched_keys(groups: &[StoredWatchedAliasGroup]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for group in groups {
        for id in &group.ids {
            for (season, episodes) in &group.seasons {
                for episode in episodes {
                    out.insert(watched_item_key(
                        &group.media_type,
                        id,
                        if *season == -1 { None } else { Some(*season) },
                        if *episode == -1 { None } else { Some(*episode) },
                    ));
                }
            }
        }
    }
    out
}

// ---------- episode actions & meta projections (WatchedEpisodeActions.kt) ----------

/// Ports `String?.isEpisodicType()` (core/media/EpisodicType.kt,
/// anime included).
pub fn is_episodic_type(media_type: Option<&str>) -> bool {
    let Some(t) = media_type else { return false };
    let t = t.trim().to_lowercase();
    matches!(t.as_str(), "series" | "show" | "tv" | "tvshow" | "anime")
}

/// Ports `seasonSortKey` (SeriesSeasonSupport.kt): specials/null sort last.
pub fn season_sort_key(season: Option<i64>) -> i64 {
    match season {
        Some(s) if s > 0 => s,
        _ => i64::MAX,
    }
}

/// Ports `MetaDetails.sortedPlayableEpisodes()` (SeriesPlaybackResolver.kt).
pub fn sorted_playable_episodes(meta: &MetaDetails) -> Vec<MetaVideo> {
    let mut episodes: Vec<MetaVideo> = meta
        .videos
        .iter()
        .filter(|v| v.season.is_some() || v.episode.is_some())
        .cloned()
        .collect();
    episodes.sort_by(|a, b| {
        (
            season_sort_key(a.season),
            a.episode.unwrap_or(i64::MAX),
            a.released.clone().unwrap_or_default(),
            a.title.clone().unwrap_or_default(),
        )
            .cmp(&(
                season_sort_key(b.season),
                b.episode.unwrap_or(i64::MAX),
                b.released.clone().unwrap_or_default(),
                b.title.clone().unwrap_or_default(),
            ))
    });
    episodes
}

/// Ports `MetaPreview.toWatchedItem`.
pub fn preview_to_watched_item(preview: &MetaPreview, marked_at_epoch_ms: i64) -> WatchedItem {
    WatchedItem {
        id: preview.id.clone(),
        media_type: preview.media_type.clone(),
        name: preview.name.clone(),
        poster: preview.poster.clone(),
        release_info: preview.release_info.clone(),
        marked_at_epoch_ms,
        ..Default::default()
    }
}

/// Ports `MetaDetails.toSeriesWatchedItem`.
pub fn to_series_watched_item(meta: &MetaDetails, marked_at_epoch_ms: i64) -> WatchedItem {
    WatchedItem {
        id: meta.id.clone(),
        media_type: meta.media_type.clone(),
        name: meta.name.clone(),
        poster: meta.poster.clone(),
        release_info: meta.release_info.clone(),
        marked_at_epoch_ms,
        ..Default::default()
    }
}

/// Ports `MetaDetails.toEpisodeWatchedItem`: title falls back to the
/// series name when blank; poster prefers the episode thumbnail, then
/// background, then the series poster.
pub fn to_episode_watched_item(
    meta: &MetaDetails,
    video: &MetaVideo,
    marked_at_epoch_ms: i64,
) -> WatchedItem {
    let title = video
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| meta.name.clone());
    WatchedItem {
        id: meta.id.clone(),
        media_type: meta.media_type.clone(),
        name: title,
        poster: video
            .thumbnail
            .clone()
            .or_else(|| meta.background.clone())
            .or_else(|| meta.poster.clone()),
        release_info: meta.release_info.clone(),
        season: video.season,
        episode: video.episode,
        video_id: Some(video.id.clone()),
        marked_at_epoch_ms,
        ..Default::default()
    }
}

fn to_domain_released_episode(video: &MetaVideo) -> WatchingReleasedEpisode {
    WatchingReleasedEpisode {
        video_id: video.id.clone(),
        season_number: video.season,
        episode_number: video.episode,
        title: video.title.clone(),
        thumbnail: video.thumbnail.clone(),
        released_date: video.released.clone(),
        available: video.available,
        ..Default::default()
    }
}

/// Ports `MetaDetails.episodePlaybackId`.
pub fn episode_playback_id(meta: &MetaDetails, video: &MetaVideo) -> String {
    crate::continuity::build_playback_video_id(
        &WatchingContentRef {
            media_type: meta.media_type.clone(),
            id: meta.id.clone(),
        },
        video.season,
        video.episode,
        Some(&video.id),
    )
}

/// Ports `MetaDetails.releasedPlayableEpisodes(todayIsoDate)`.
pub fn released_playable_episodes(
    meta: &MetaDetails,
    ctx: &ReleaseContext,
) -> Vec<MetaVideo> {
    let playable = sorted_playable_episodes(meta);
    let released_ids: BTreeSet<String> = policies::released_episodes(
        &playable.iter().map(to_domain_released_episode).collect::<Vec<_>>(),
        ctx,
    )
    .into_iter()
    .map(|e| e.video_id)
    .collect();
    playable
        .into_iter()
        .filter(|episode| released_ids.contains(&episode.id))
        .collect()
}

/// Ports `MetaDetails.releasedMainSeasonEpisodes(todayIsoDate)`.
pub fn meta_released_main_season_episodes(
    meta: &MetaDetails,
    ctx: &ReleaseContext,
) -> Vec<MetaVideo> {
    let playable = sorted_playable_episodes(meta);
    let released_ids: BTreeSet<String> = policies::released_main_season_episodes(
        &playable.iter().map(to_domain_released_episode).collect::<Vec<_>>(),
        ctx,
    )
    .into_iter()
    .map(|e| e.video_id)
    .collect();
    playable
        .into_iter()
        .filter(|episode| released_ids.contains(&episode.id))
        .collect()
}

/// Ports `MetaDetails.previousReleasedEpisodesBefore`.
pub fn previous_released_episodes_before(
    meta: &MetaDetails,
    target: &MetaVideo,
    ctx: &ReleaseContext,
) -> Vec<MetaVideo> {
    let target_id = episode_playback_id(meta, target);
    released_playable_episodes(meta, ctx)
        .into_iter()
        .take_while(|episode| episode_playback_id(meta, episode) != target_id)
        .collect()
}

/// Ports `MetaDetails.releasedEpisodesForSeason`.
pub fn released_episodes_for_season(
    meta: &MetaDetails,
    season_number: Option<i64>,
    ctx: &ReleaseContext,
) -> Vec<MetaVideo> {
    let normalized = policies::normalize_season_number(season_number);
    released_playable_episodes(meta, ctx)
        .into_iter()
        .filter(|episode| policies::normalize_season_number(episode.season) == normalized)
        .collect()
}

/// Ports `MetaDetails.hasWatchedAllMainSeasonEpisodes(todayIsoDate, pred)`:
/// the domain check runs over playable episodes mapped back by video id.
pub fn meta_has_watched_all_main_season_episodes(
    meta: &MetaDetails,
    ctx: &ReleaseContext,
    is_episode_watched: &dyn Fn(&MetaVideo) -> bool,
) -> bool {
    let playable = sorted_playable_episodes(meta);
    let domain_episodes: Vec<WatchingReleasedEpisode> =
        playable.iter().map(to_domain_released_episode).collect();
    policies::has_watched_all_main_season_episodes(&domain_episodes, ctx, &|domain_episode| {
        playable
            .iter()
            .find(|episode| episode.id == domain_episode.video_id)
            .map(|episode| is_episode_watched(episode))
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::WatchProgressSource as Source;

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

    fn key_of(item: &WatchedItem) -> String {
        watched_item_key(&item.media_type, &item.id, item.season, item.episode)
    }

    // NOT execution-compared — mirrors WatchedRepositoryTest.kt snapshot tests.
    #[test]
    fn snapshot_merge_mirrors_kotlin_tests() {
        // snapshot_dropsRemoteLoadedLocalMissingFromServerDespiteLegacyZeroPushWatermark
        let remote_loaded = witem("remote-loaded", "movie", None, None, 1_000);
        let merged = merge_watched_snapshot(&[], &[remote_loaded], &BTreeSet::new(), false);
        assert!(merged.items.is_empty());
        assert!(merged.dirty_keys.is_empty());

        // snapshot_preservesGenuinePendingLocalMarkMissingFromServer
        let pending = witem("pending", "movie", None, None, 1_000);
        let pending_key = key_of(&pending);
        let merged = merge_watched_snapshot(
            &[],
            std::slice::from_ref(&pending),
            &BTreeSet::from([pending_key.clone()]),
            false,
        );
        assert_eq!(merged.items, BTreeMap::from([(pending_key.clone(), pending.clone())]));
        assert_eq!(merged.dirty_keys, BTreeSet::from([pending_key]));

        // snapshot_acknowledgesOnlyDirtyKeyWithEqualOrNewerRemoteItem
        let acknowledged_local = witem("acknowledged", "movie", None, None, 1_000);
        let still_pending = witem("still-pending", "movie", None, None, 2_000);
        let mut acknowledged_remote = acknowledged_local.clone();
        acknowledged_remote.name = "server copy".to_string();
        let ack_key = key_of(&acknowledged_local);
        let pending_key = key_of(&still_pending);
        let merged = merge_watched_snapshot(
            std::slice::from_ref(&acknowledged_remote),
            &[acknowledged_local, still_pending.clone()],
            &BTreeSet::from([ack_key.clone(), pending_key.clone()]),
            false,
        );
        assert_eq!(merged.items.get(&ack_key), Some(&acknowledged_remote));
        assert_eq!(merged.items.get(&pending_key), Some(&still_pending));
        assert_eq!(merged.dirty_keys, BTreeSet::from([pending_key.clone()]));

        // providerSnapshot_acknowledgesPendingMarkByPresence
        let local_item = witem("pending", "movie", None, None, 1_999);
        let mut remote_item = local_item.clone();
        remote_item.marked_at_epoch_ms = 1_000;
        let key = key_of(&local_item);
        let merged = merge_watched_snapshot(
            std::slice::from_ref(&remote_item),
            std::slice::from_ref(&local_item),
            &BTreeSet::from([key.clone()]),
            true,
        );
        assert!(merged.dirty_keys.is_empty());
        assert_eq!(merged.items.get(&key), Some(&remote_item));
    }

    // NOT execution-compared — mirrors WatchedRepositoryTest.kt:172
    // (`successfulPush_acknowledgesOnlyPushedDirtyKey`).
    #[test]
    fn acknowledge_push_mirrors_kotlin_test() {
        let pushed = witem("pushed", "movie", None, None, 1_000);
        let pending = witem("pending", "movie", None, None, 2_000);
        let pushed_key = key_of(&pushed);
        let pending_key = key_of(&pending);
        let remaining = acknowledge_successful_watched_push(
            &BTreeMap::from([(pushed_key.clone(), pushed.clone()), (pending_key.clone(), pending)]),
            &BTreeSet::from([pushed_key.clone(), pending_key.clone()]),
            std::slice::from_ref(&pushed),
        );
        assert_eq!(remaining, BTreeSet::from([pending_key]));
    }

    // NOT execution-compared — mirrors WatchedRepositoryTest.kt:244
    // (`watchedItemsForSource_keepsProviderSnapshotsIsolated`) and :222
    // (`playbackCompletionWatchedMarks_doNotMirrorToTrackerHistory`).
    #[test]
    fn source_isolation_and_mirror_flag_mirror_kotlin_tests() {
        let nuvio = witem("nuvio", "movie", None, None, 1_000);
        let trakt = witem("trakt", "movie", None, None, 2_000);
        let simkl = witem("simkl", "movie", None, None, 3_000);
        let providers = BTreeMap::from([
            ("trakt".to_string(), vec![trakt.clone()]),
            ("simkl".to_string(), vec![simkl.clone()]),
        ]);
        assert_eq!(
            watched_items_for_source(Source::NuvioSync, std::slice::from_ref(&nuvio), &providers),
            vec![nuvio]
        );
        assert_eq!(
            watched_items_for_source(Source::Trakt, &[], &providers),
            vec![trakt]
        );
        assert_eq!(
            watched_items_for_source(Source::Simkl, &[], &providers),
            vec![simkl]
        );

        assert!(!should_mirror_watched_mark_to_trackers(
            WatchedTrackerHistorySync::Skip,
            true
        ));
        assert!(should_mirror_watched_mark_to_trackers(
            WatchedTrackerHistorySync::Mirror,
            true
        ));
        assert!(!should_mirror_watched_mark_to_trackers(
            WatchedTrackerHistorySync::Mirror,
            false
        ));
    }

    // NOT execution-compared — mirrors StoredWatchedPayload.kt
    // (`compactProviderWatchedItems`/`expandProviderWatchedItems`,
    // `compactExtraWatchedKeys`/`expandExtraWatchedKeys` round-trips).
    #[test]
    fn provider_compaction_round_trips() {
        let items = vec![
            witem("tt1", "series", Some(1), Some(2), 200),
            witem("tt1", "series", Some(1), Some(1), 100),
            witem("tt2", "movie", None, None, 300),
            witem("tt1", "series", None, None, 50),
        ];
        let expanded = expand_provider_watched_items(&compact_provider_watched_items(&items));
        let sort_key = |i: &WatchedItem| {
            (
                i.id.clone(),
                i.media_type.clone(),
                i.season,
                i.episode,
                i.marked_at_epoch_ms,
            )
        };
        let mut want = items.clone();
        want.sort_by_key(sort_key);
        let mut got = expanded;
        got.sort_by_key(sort_key);
        assert_eq!(got, want);

        let keys: BTreeSet<String> = [
            "series:tt1:1:2",
            "series:tt1:1:1",
            "series:tt2:-1:-1",
            "movie:tt9:-1:-1",
            "not-a-key",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let round = expand_extra_watched_keys(&compact_extra_watched_keys(&keys));
        let want_keys: BTreeSet<String> = keys
            .iter()
            .filter(|k| parse_stored_watched_key(k).is_some())
            .cloned()
            .collect();
        assert_eq!(round, want_keys);
    }

    #[test]
    fn stored_key_parsing() {
        assert_eq!(
            parse_stored_watched_key("movie:tt1:-1:-1"),
            Some(("movie".into(), "tt1".into(), -1, -1))
        );
        // Colon-bearing ids: first colon splits type, last two split coords.
        assert_eq!(
            parse_stored_watched_key("series:tmdb:123:1:2"),
            Some(("series".into(), "tmdb:123".into(), 1, 2))
        );
        assert_eq!(parse_stored_watched_key("a:b"), None);
        assert_eq!(parse_stored_watched_key("movie::1:2"), None);
        assert_eq!(parse_stored_watched_key("movie:tt1:x:2"), None);
        assert_eq!(parse_stored_watched_key(":tt1:1:2"), None);
    }

    // NOT execution-compared — mirrors WatchedRepository.kt:117-118
    // and WatchedRepositoryTest.kt:18 (`oversizedLegacyPayload_isNotRestored`).
    #[test]
    fn payload_size_guard_mirrors_kotlin_test() {
        assert!(should_restore_watched_payload(4 * 1024 * 1024));
        assert!(!should_restore_watched_payload(4 * 1024 * 1024 + 1));
    }
}
