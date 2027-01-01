//! Continue-watching item projection (Phase 3 step 4). Ports the
//! pure parts of `features/watchprogress/WatchProgressModels.kt`
//! (`toContinueWatchingItem` :295, `toUpNextContinueWatchingItem`
//! :347, `buildContinueWatchingEpisodeSubtitle` :402), the cloud
//! poster fallback (`features/cloud/CloudLibraryModels.kt:54-84`),
//! release-alert state (`AirDateUtils.kt:87`), and the
//! meta-based next-released-episode selection
//! (`features/details/SeriesPlaybackResolver.kt:66-125`).
//!
//! NOT execution-compared: the Kotlin subtitle path goes through
//! localized strings (parity shim stubs them, Phase 3 Q5-A), so
//! the projection is pinned by Rust unit tests derived from the
//! Kotlin source instead. Subtitle helpers below mirror the real
//! (non-localized) logic: episode code `S{s} E{e}`/`E{e}`, title
//! passthrough, generic `Episode N` titles normalised.

use std::collections::BTreeSet;

use ruvio_models::{
    ContinueWatchingItem, MetaDetails, MetaVideo, WatchProgressEntry, WatchingContentRef,
};

use crate::continuity::build_playback_video_id;
use crate::policies::{normalize_season_number, should_surface_next_episode};
use crate::release_dates::{parse_episode_release_epoch_ms, ReleaseContext};
use crate::watched::sorted_playable_episodes;

/// Kotlin `CloudLibraryContentType` (CloudLibraryModels.kt:54).
pub const CLOUD_LIBRARY_CONTENT_TYPE: &str = "cloud";

/// Kotlin `TorboxCloudLibraryPosterUrl` (:55).
pub const TORBOX_CLOUD_LIBRARY_POSTER_URL: &str =
    "https://torbox.app/assets/logo-bb7a9579.svg";
/// Kotlin `PremiumizeCloudLibraryPosterUrl` (:56).
pub const PREMIUMIZE_CLOUD_LIBRARY_POSTER_URL: &str =
    "https://www.premiumize.me/icon_normal.svg";

/// Ports `String?.nonBlankOrNull()` (WatchProgressModels.kt:400):
/// the value when it holds a non-whitespace character, else None.
/// The original (untrimmed) string is kept, exactly like Kotlin.
fn non_blank(value: &Option<String>) -> Option<String> {
    value.clone().filter(|v| !v.trim().is_empty())
}

/// Ports `cloudLibraryProviderId` (CloudLibraryModels.kt:79-84):
/// trim, strip the `cloud:` prefix, take before the next `:`,
/// lowercase.
pub fn cloud_library_provider_id(provider_id_or_content_id: Option<&str>) -> String {
    let raw = provider_id_or_content_id.unwrap_or_default().trim();
    let after_cloud = raw.strip_prefix("cloud:").unwrap_or(raw);
    after_cloud
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Ports `cloudLibraryProviderPosterUrl` (CloudLibraryModels.kt:66-72).
pub fn cloud_library_provider_poster_url(
    provider_id_or_content_id: Option<&str>,
) -> Option<String> {
    match cloud_library_provider_id(provider_id_or_content_id).as_str() {
        "torbox" => Some(TORBOX_CLOUD_LIBRARY_POSTER_URL.to_string()),
        "premiumize" => Some(PREMIUMIZE_CLOUD_LIBRARY_POSTER_URL.to_string()),
        _ => None,
    }
}

/// Ports `WatchProgressEntry.cloudLibraryPosterFallbackUrl`
/// (WatchProgressModels.kt:339-345): cloud content only, resolved
/// from the parent id first, then the provider addon id.
pub fn cloud_library_poster_fallback_url(entry: &WatchProgressEntry) -> Option<String> {
    if !entry.content_type.eq_ignore_ascii_case(CLOUD_LIBRARY_CONTENT_TYPE)
        && !entry
            .parent_meta_type
            .eq_ignore_ascii_case(CLOUD_LIBRARY_CONTENT_TYPE)
    {
        return None;
    }
    cloud_library_provider_poster_url(Some(&entry.parent_meta_id))
        .or_else(|| cloud_library_provider_poster_url(entry.provider_addon_id.as_deref()))
}

/// Ports `localizedSeasonEpisodeCode` (LocalizedUiText.kt:87-98)
/// English fallbacks: `S{s} E{e}`, `E{e}`, or none.
pub fn localized_season_episode_code(
    season_number: Option<i64>,
    episode_number: Option<i64>,
) -> Option<String> {
    match (season_number, episode_number) {
        (Some(s), Some(e)) => Some(format!("S{s} E{e}")),
        (None, Some(e)) => Some(format!("E{e}")),
        _ => None,
    }
}

/// The digit run of a generic episode title
/// (`(?i)^Episode\s+(\d+)$`, LocalizedUiText.kt:75), if the whole
/// title has that shape.
fn generic_episode_digits(title: &str) -> Option<&str> {
    let prefix = title.get(.."episode".len())?;
    if !prefix.eq_ignore_ascii_case("episode") {
        return None;
    }
    let rest = &title["episode".len()..];
    // `\s+` requires at least one whitespace character.
    if !rest.chars().next()?.is_whitespace() {
        return None;
    }
    let digits = rest.trim_start();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(digits)
}

/// Ports `localizedEpisodeTitle` (LocalizedUiText.kt:78-85):
/// blank → none; generic `Episode N` → `Episode N` (English
/// fallback wording; number = captured digits, else the episode
/// number, else the title itself); anything else passes through
/// trimmed.
pub fn localized_episode_title(
    episode_title: Option<&str>,
    episode_number: Option<i64>,
) -> Option<String> {
    let title = episode_title?.trim();
    if title.is_empty() {
        return None;
    }
    if let Some(digits) = generic_episode_digits(title) {
        if let Some(n) = digits.parse::<i64>().ok().or(episode_number) {
            return Some(format!("Episode {n}"));
        }
    }
    Some(title.to_string())
}

/// Ports `buildContinueWatchingEpisodeSubtitle`
/// (WatchProgressModels.kt:402-410).
pub fn build_continue_watching_episode_subtitle(
    season_number: Option<i64>,
    episode_number: Option<i64>,
    episode_title: Option<&str>,
) -> String {
    let episode_code = localized_season_episode_code(season_number, episode_number);
    let title = localized_episode_title(episode_title, episode_number);
    [episode_code, title]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" • ")
}

/// Ports `ReleaseAlertState` + `calculateReleaseAlertState`
/// (AirDateUtils.kt:87-118).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseAlertState {
    pub is_release_alert: bool,
    pub is_new_season_release: bool,
}

pub fn calculate_release_alert_state(
    seed_last_updated_epoch_ms: i64,
    seed_season_number: Option<i64>,
    next_season_number: Option<i64>,
    released_iso: Option<&str>,
    ctx: &ReleaseContext<'_>,
) -> ReleaseAlertState {
    let Some(release_epoch) = parse_episode_release_epoch_ms(released_iso, ctx) else {
        return ReleaseAlertState {
            is_release_alert: false,
            is_new_season_release: false,
        };
    };
    let now_ms = ctx.now_epoch_ms;
    let sixty_days_ms = 60 * 24 * 60 * 60 * 1000i64;
    let has_aired = now_ms >= release_epoch;
    let is_release_alert = has_aired
        && release_epoch > seed_last_updated_epoch_ms
        && (now_ms - release_epoch) < sixty_days_ms;
    let is_new_season_release = is_release_alert
        && seed_season_number.is_some()
        && next_season_number.is_some()
        && next_season_number != seed_season_number;
    ReleaseAlertState {
        is_release_alert,
        is_new_season_release,
    }
}

/// Ports `MetaDetails.nextReleasedEpisodeAfter`
/// (SeriesPlaybackResolver.kt:79-125) over the Rust
/// `sorted_playable_episodes` ordering — including the anime
/// absolute-numbering fallback.
pub fn next_released_episode_after_meta(
    meta: &MetaDetails,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    show_unaired_next_up: bool,
    ctx: &ReleaseContext<'_>,
) -> Option<MetaVideo> {
    let sorted_episodes = sorted_playable_episodes(meta);
    let content = WatchingContentRef::new(&meta.media_type, &meta.id);
    let watched_video_id =
        build_playback_video_id(&content, season_number, episode_number, None);
    let mut watched_index = sorted_episodes.iter().position(|episode| {
        build_playback_video_id(
            &content,
            episode.season,
            episode.episode,
            Some(&episode.id),
        ) == watched_video_id
    });

    // Anime fallback: seed not found by season+episode — match by
    // global index into the main-season episodes.
    if watched_index.is_none() {
        if let (Some(seed_season), Some(seed_episode)) = (season_number, episode_number) {
            let main_indices: Vec<usize> = sorted_episodes
                .iter()
                .enumerate()
                .filter(|(_, ep)| normalize_season_number(ep.season) > 0)
                .map(|(i, _)| i)
                .collect();
            let addon_seasons: BTreeSet<i64> = main_indices
                .iter()
                .map(|&i| normalize_season_number(sorted_episodes[i].season))
                .collect();
            if seed_season == 1 && addon_seasons.len() > 1 && seed_episode > 0 {
                let global_index = (seed_episode - 1) as usize;
                watched_index = main_indices.get(global_index).copied();
            }
        }
    }

    let watched_index = watched_index?;
    let watched_episode_season = sorted_episodes[watched_index].season;
    sorted_episodes
        .iter()
        .skip(watched_index + 1)
        .filter(|episode| {
            should_surface_next_episode(
                watched_episode_season,
                episode.season,
                episode.released.as_deref(),
                show_unaired_next_up,
                episode.available,
                ctx,
            )
        })
        .find(|episode| normalize_season_number(episode.season) > 0)
        .cloned()
}

/// Ports `WatchProgressEntry.toContinueWatchingItem`
/// (WatchProgressModels.kt:295-337).
pub fn to_continue_watching_item(entry: &WatchProgressEntry) -> ContinueWatchingItem {
    let normalized = entry.normalized_completion();
    let cloud_poster_url =
        non_blank(&cloud_library_poster_fallback_url(&normalized));
    let resolved_poster = non_blank(&normalized.poster).or(cloud_poster_url);
    let resolved_background = non_blank(&normalized.background);
    let resolved_episode_thumbnail = non_blank(&normalized.episode_thumbnail);
    let explicit_resume_progress_fraction = normalized
        .normalized_progress_percent()
        .filter(|percent| normalized.duration_ms <= 0 && *percent > 0.0)
        .map(|percent| (percent / 100.0).clamp(0.0, 1.0));

    ContinueWatchingItem {
        parent_meta_id: normalized.parent_meta_id.clone(),
        parent_meta_type: normalized.parent_meta_type.clone(),
        video_id: normalized.video_id.clone(),
        title: normalized.title.clone(),
        subtitle: build_continue_watching_episode_subtitle(
            normalized.season_number,
            normalized.episode_number,
            normalized.episode_title.as_deref(),
        ),
        image_url: resolved_episode_thumbnail
            .clone()
            .or_else(|| resolved_background.clone())
            .or_else(|| resolved_poster.clone()),
        logo: non_blank(&normalized.logo),
        poster: resolved_poster,
        background: resolved_background,
        season_number: normalized.season_number,
        episode_number: normalized.episode_number,
        episode_title: non_blank(&normalized.episode_title),
        episode_thumbnail: resolved_episode_thumbnail,
        pause_description: non_blank(&normalized.pause_description),
        released: None,
        is_next_up: false,
        next_up_seed_season_number: None,
        next_up_seed_episode_number: None,
        resume_position_ms: if explicit_resume_progress_fraction.is_some() {
            0
        } else {
            normalized.last_position_ms
        },
        resume_progress_fraction: explicit_resume_progress_fraction,
        duration_ms: normalized.duration_ms,
        progress_fraction: normalized.progress_fraction(),
        is_release_alert: false,
        is_new_season_release: false,
        ..Default::default()
    }
}

/// Ports `WatchProgressEntry.toUpNextContinueWatchingItem`
/// (WatchProgressModels.kt:347-398).
pub fn to_up_next_continue_watching_item(
    entry: &WatchProgressEntry,
    next_episode: &MetaVideo,
    ctx: &ReleaseContext<'_>,
) -> ContinueWatchingItem {
    let alert_state = calculate_release_alert_state(
        entry.last_updated_epoch_ms,
        entry.season_number,
        next_episode.season,
        next_episode.released.as_deref(),
        ctx,
    );
    let resolved_poster = non_blank(&entry.poster);
    let resolved_background = non_blank(&entry.background);
    let resolved_current_episode_thumbnail = non_blank(&entry.episode_thumbnail);
    let resolved_next_episode_thumbnail = non_blank(&next_episode.thumbnail);
    let video_id = if !next_episode.id.trim().is_empty() {
        next_episode.id.clone()
    } else {
        // Kotlin `buildPlaybackVideoId` delegates with an empty
        // content type (WatchProgressModels.kt:413-423).
        build_playback_video_id(
            &WatchingContentRef::new("", &entry.parent_meta_id),
            next_episode.season,
            next_episode.episode,
            Some(&next_episode.id),
        )
    };

    ContinueWatchingItem {
        parent_meta_id: entry.parent_meta_id.clone(),
        parent_meta_type: entry.parent_meta_type.clone(),
        video_id,
        title: entry.title.clone(),
        subtitle: build_continue_watching_episode_subtitle(
            next_episode.season,
            next_episode.episode,
            next_episode.title.as_deref(),
        ),
        image_url: resolved_next_episode_thumbnail
            .clone()
            .or_else(|| resolved_current_episode_thumbnail.clone())
            .or_else(|| resolved_background.clone())
            .or_else(|| resolved_poster.clone()),
        logo: non_blank(&entry.logo),
        poster: resolved_poster,
        background: resolved_background,
        season_number: next_episode.season,
        episode_number: next_episode.episode,
        episode_title: non_blank(&next_episode.title),
        episode_thumbnail: resolved_next_episode_thumbnail,
        pause_description: non_blank(&next_episode.overview),
        released: non_blank(&next_episode.released),
        is_next_up: true,
        next_up_seed_season_number: entry.season_number,
        next_up_seed_episode_number: entry.episode_number,
        resume_position_ms: 0,
        resume_progress_fraction: None,
        duration_ms: 0,
        progress_fraction: 0.0,
        is_release_alert: alert_state.is_release_alert,
        is_new_season_release: alert_state.is_new_season_release,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::WatchProgressEntry;

    fn ctx(now_ms: i64) -> ReleaseContext<'static> {
        ReleaseContext::utc("2026-06-15", now_ms)
    }

    fn entry() -> WatchProgressEntry {
        WatchProgressEntry {
            content_type: "series".to_string(),
            parent_meta_id: "tt1".to_string(),
            parent_meta_type: "series".to_string(),
            video_id: "tt1:1:2".to_string(),
            title: "Show".to_string(),
            poster: Some("poster".to_string()),
            background: Some("bg".to_string()),
            season_number: Some(1),
            episode_number: Some(2),
            episode_title: Some("Pilot".to_string()),
            episode_thumbnail: Some("thumb".to_string()),
            last_position_ms: 600_000,
            duration_ms: 3_600_000,
            last_updated_epoch_ms: 10_000,
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors WatchProgressModels.kt:295-337.
    #[test]
    fn cw_item_projection_resume_row() {
        let item = to_continue_watching_item(&entry());
        assert_eq!(item.parent_meta_id, "tt1");
        assert_eq!(item.subtitle, "S1 E2 • Pilot");
        assert_eq!(item.image_url.as_deref(), Some("thumb"));
        assert_eq!(item.poster.as_deref(), Some("poster"));
        assert_eq!(item.background.as_deref(), Some("bg"));
        assert!(!item.is_next_up);
        assert_eq!(item.resume_position_ms, 600_000);
        assert_eq!(item.resume_progress_fraction, None);
        assert!((item.progress_fraction - 600_000.0 / 3_600_000.0).abs() < 1e-9);
    }

    // NOT execution-compared — mirrors WatchProgressModels.kt:303-305,
    // 325-326 (explicit percent without duration).
    #[test]
    fn cw_item_projection_explicit_percent_without_duration() {
        let mut e = entry();
        e.duration_ms = 0;
        e.last_position_ms = 0;
        e.progress_percent = Some(42.0);
        let item = to_continue_watching_item(&e);
        assert_eq!(item.resume_progress_fraction, Some(0.42));
        assert_eq!(item.resume_position_ms, 0);
    }

    // NOT execution-compared — mirrors CloudLibraryModels.kt:66-84
    // via WatchProgressModels.kt:339-345.
    #[test]
    fn cw_item_projection_cloud_poster_fallback() {
        let mut e = entry();
        e.content_type = "cloud".to_string();
        e.parent_meta_id = "cloud:torbox:file-1".to_string();
        e.poster = None;
        let item = to_continue_watching_item(&e);
        assert_eq!(
            item.poster.as_deref(),
            Some(TORBOX_CLOUD_LIBRARY_POSTER_URL)
        );
        // Non-cloud content never resolves a provider poster.
        let mut plain = entry();
        plain.parent_meta_id = "cloud:torbox:file-1".to_string();
        plain.poster = None;
        assert_eq!(to_continue_watching_item(&plain).poster, None);
    }

    // NOT execution-compared — mirrors WatchProgressModels.kt:347-398
    // and AirDateUtils.kt:87-118.
    #[test]
    fn cw_item_projection_next_up_row_and_alert() {
        let next = MetaVideo {
            id: "tt1:1:3".to_string(),
            title: Some("Next".to_string()),
            released: Some("2026-06-10".to_string()),
            overview: Some("overview".to_string()),
            thumbnail: Some("next-thumb".to_string()),
            season: Some(1),
            episode: Some(3),
            ..Default::default()
        };
        // now = 2026-06-15; released 5 days ago, after the seed stamp.
        let item = to_up_next_continue_watching_item(&entry(), &next, &ctx(1_781_481_600_000));
        assert!(item.is_next_up);
        assert_eq!(item.video_id, "tt1:1:3");
        assert_eq!(item.subtitle, "S1 E3 • Next");
        assert_eq!(item.image_url.as_deref(), Some("next-thumb"));
        assert_eq!(item.pause_description.as_deref(), Some("overview"));
        assert_eq!(item.released.as_deref(), Some("2026-06-10"));
        assert_eq!(item.next_up_seed_season_number, Some(1));
        assert_eq!(item.next_up_seed_episode_number, Some(2));
        assert!(item.is_release_alert);
        assert!(!item.is_new_season_release);

        // Season rollover flags a new-season release.
        let next_season = MetaVideo {
            season: Some(2),
            episode: Some(1),
            ..next.clone()
        };
        let item2 =
            to_up_next_continue_watching_item(&entry(), &next_season, &ctx(1_781_481_600_000));
        assert!(item2.is_release_alert);
        assert!(item2.is_new_season_release);
    }

    // NOT execution-compared — mirrors SeriesPlaybackResolver.kt:79-125.
    #[test]
    fn next_released_episode_after_meta_selects_released_main_season() {
        let ep = |id: &str, s: i64, e: i64, released: &str| MetaVideo {
            id: id.to_string(),
            released: Some(released.to_string()),
            season: Some(s),
            episode: Some(e),
            ..Default::default()
        };
        let meta = MetaDetails {
            id: "tt1".to_string(),
            media_type: "series".to_string(),
            videos: vec![
                ep("tt1:1:1", 1, 1, "2026-01-01"),
                ep("tt1:1:2", 1, 2, "2026-01-08"),
                ep("tt1:1:3", 1, 3, "2999-01-01"),
                ep("tt1:2:1", 2, 1, "2026-06-01"),
            ],
            ..Default::default()
        };
        // After S1E2: S1E3 is unaired (hidden), S2E1 released → wins.
        let next = next_released_episode_after_meta(
            &meta,
            Some(1),
            Some(2),
            false,
            &ctx(1_781_481_600_000),
        )
        .expect("next episode");
        assert_eq!(next.id, "tt1:2:1");
        // showUnaired surfaces S1E3 instead.
        let next = next_released_episode_after_meta(
            &meta,
            Some(1),
            Some(2),
            true,
            &ctx(1_781_481_600_000),
        )
        .expect("next episode");
        assert_eq!(next.id, "tt1:1:3");
        // Unknown seed → none.
        assert!(next_released_episode_after_meta(
            &meta,
            Some(9),
            Some(9),
            false,
            &ctx(1_781_481_600_000),
        )
        .is_none());
    }

    // NOT execution-compared — mirrors LocalizedUiText.kt:78-85.
    #[test]
    fn localized_episode_title_generic_and_passthrough() {
        assert_eq!(
            localized_episode_title(Some("Episode 12"), None).as_deref(),
            Some("Episode 12")
        );
        assert_eq!(
            localized_episode_title(Some("episode  7"), None).as_deref(),
            Some("Episode 7")
        );
        assert_eq!(
            localized_episode_title(Some(" Pilot "), None).as_deref(),
            Some("Pilot")
        );
        assert_eq!(localized_episode_title(Some("  "), Some(3)), None);
        assert_eq!(localized_episode_title(None, Some(3)), None);
        // "Episode" without a number is not generic-shaped.
        assert_eq!(
            localized_episode_title(Some("Episode"), None).as_deref(),
            Some("Episode")
        );
    }
}
