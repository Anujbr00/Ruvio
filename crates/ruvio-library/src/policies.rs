//! Watching policies. Ports `features/watching/domain/WatchingPolicies.kt`.
//!
//! Note: `isReleasedBy` takes `todayIsoDate` in Kotlin but never uses
//! it (the aired check compares exact instants); Ruvio drops the
//! unused parameter and relies on [`ReleaseContext::now_epoch_ms`].

use crate::release_dates::{
    days_until_episode_release, is_episode_release_aired, ReleaseContext,
};
use ruvio_models::{
    WatchingCompletedEpisode, WatchingContentRef, WatchingProgressRecord, WatchingReleasedEpisode,
    WatchingWatchedRecord,
};

const UPCOMING_NEXT_SEASON_WINDOW_DAYS: i64 = 7;

/// Ports `normalizeSeasonNumber`: null/negative → 0.
pub fn normalize_season_number(season_number: Option<i64>) -> i64 {
    season_number.unwrap_or(0).max(0)
}

/// Ports `String?.isSeriesLikeWatchingContentType()` (SeriesContinuity.kt).
pub fn is_series_like_watching_type(media_type: Option<&str>) -> bool {
    let Some(t) = media_type else { return false };
    let t = t.trim();
    t.eq_ignore_ascii_case("series")
        || t.eq_ignore_ascii_case("tv")
        || t.eq_ignore_ascii_case("show")
        || t.eq_ignore_ascii_case("tvshow")
}

/// Ports `isReleasedBy`: unavailable → false; unparseable date → true.
pub fn is_released_by(
    released_date: Option<&str>,
    available: bool,
    ctx: &ReleaseContext,
) -> bool {
    if !available {
        return false;
    }
    is_episode_release_aired(released_date, ctx).unwrap_or(true)
}

fn is_explicitly_released_by(released_date: Option<&str>, ctx: &ReleaseContext) -> bool {
    is_episode_release_aired(released_date, ctx).unwrap_or(false)
}

/// Ports `daysUntilExplicitRelease`.
pub fn days_until_explicit_release(
    released_date: Option<&str>,
    ctx: &ReleaseContext,
) -> Option<i64> {
    days_until_episode_release(&ctx.today_iso_date, released_date, ctx)
}

/// Ports `shouldSurfaceNextEpisode`.
pub fn should_surface_next_episode(
    watched_season_number: Option<i64>,
    candidate_season_number: Option<i64>,
    released_date: Option<&str>,
    show_unaired_next_up: bool,
    available: bool,
    ctx: &ReleaseContext,
) -> bool {
    let is_season_rollover =
        normalize_season_number(candidate_season_number) != normalize_season_number(watched_season_number);
    if !available {
        let Some(days_until_release) = days_until_explicit_release(released_date, ctx) else {
            return false;
        };
        if days_until_release <= 0 {
            return true;
        }
        if !show_unaired_next_up {
            return false;
        }
        return !is_season_rollover || days_until_release <= UPCOMING_NEXT_SEASON_WINDOW_DAYS;
    }
    if !is_season_rollover {
        if show_unaired_next_up {
            return true;
        }
        return is_released_by(released_date, true, ctx);
    }

    if is_explicitly_released_by(released_date, ctx) {
        return true;
    }
    if !show_unaired_next_up {
        return false;
    }
    let Some(days_until_release) = days_until_explicit_release(released_date, ctx) else {
        return false;
    };
    (0..=UPCOMING_NEXT_SEASON_WINDOW_DAYS).contains(&days_until_release)
}

/// Ports `releasedEpisodes`.
pub fn released_episodes(
    episodes: &[WatchingReleasedEpisode],
    ctx: &ReleaseContext,
) -> Vec<WatchingReleasedEpisode> {
    episodes
        .iter()
        .filter(|episode| {
            is_released_by(episode.released_date.as_deref(), episode.available, ctx)
        })
        .cloned()
        .collect()
}

/// Ports `releasedMainSeasonEpisodes` (released, season > 0 after normalisation).
pub fn released_main_season_episodes(
    episodes: &[WatchingReleasedEpisode],
    ctx: &ReleaseContext,
) -> Vec<WatchingReleasedEpisode> {
    released_episodes(episodes, ctx)
        .into_iter()
        .filter(|episode| normalize_season_number(episode.season_number) > 0)
        .collect()
}

/// Ports `hasWatchedAllMainSeasonEpisodes`.
pub fn has_watched_all_main_season_episodes(
    episodes: &[WatchingReleasedEpisode],
    ctx: &ReleaseContext,
    is_episode_watched: &dyn Fn(&WatchingReleasedEpisode) -> bool,
) -> bool {
    let main_season = released_main_season_episodes(episodes, ctx);
    !main_season.is_empty() && main_season.iter().all(is_episode_watched)
}

/// Ports `latestCompletedSeriesEpisode`.
pub fn latest_completed_series_episode(
    content: &WatchingContentRef,
    progress_records: &[WatchingProgressRecord],
    watched_records: &[WatchingWatchedRecord],
    prefer_furthest_episode: bool,
) -> Option<WatchingCompletedEpisode> {
    let mut markers: Vec<WatchingCompletedEpisode> = Vec::new();
    for record in progress_records.iter().filter(|record| {
        record.content == *content
            && record.is_completed
            && record.season_number.is_some()
            && record.episode_number.is_some()
    }) {
        markers.push(WatchingCompletedEpisode {
            season_number: record.season_number.unwrap_or(0),
            episode_number: record.episode_number.unwrap_or(0),
            marked_at_epoch_ms: record.last_updated_epoch_ms,
        });
    }
    for record in watched_records.iter().filter(|record| {
        record.content == *content
            && record.season_number.is_some()
            && record.episode_number.is_some()
    }) {
        markers.push(WatchingCompletedEpisode {
            season_number: record.season_number.unwrap_or(0),
            episode_number: record.episode_number.unwrap_or(0),
            marked_at_epoch_ms: record.marked_at_epoch_ms,
        });
    }
    if prefer_furthest_episode {
        markers.into_iter().max_by(|a, b| {
            (
                normalize_season_number(Some(a.season_number)),
                a.episode_number,
                a.marked_at_epoch_ms,
            )
                .cmp(&(
                    normalize_season_number(Some(b.season_number)),
                    b.episode_number,
                    b.marked_at_epoch_ms,
                ))
        })
    } else {
        markers.into_iter().max_by(|a, b| {
            (
                a.marked_at_epoch_ms,
                normalize_season_number(Some(a.season_number)),
                a.episode_number,
            )
                .cmp(&(
                    b.marked_at_epoch_ms,
                    normalize_season_number(Some(b.season_number)),
                    b.episode_number,
                ))
        })
    }
}
