//! Series continuity. Ports `features/watching/domain/SeriesContinuity.kt`
//! with the approved Q5-A change: the primary action carries an action
//! *kind* instead of Kotlin's localized label string (labels are
//! shell/UI, never persisted; parity excludes label text).

use crate::policies::{
    is_released_by, is_series_like_watching_type, normalize_season_number,
    should_surface_next_episode,
};
use crate::release_dates::ReleaseContext;
use ruvio_models::{
    WatchingActionKind, WatchingCompletedEpisode, WatchingContentRef, WatchingProgressRecord,
    WatchingReleasedEpisode, WatchingSeriesPrimaryAction, WatchingWatchedRecord,
};
use std::cmp::Ordering;

/// Kotlin `DefaultContinueWatchingLimit`.
pub const DEFAULT_CONTINUE_WATCHING_LIMIT: i64 = 20;

/// Kotlin `watchingProgressRecencyComparator`. Note the season key is
/// the raw `seasonNumber ?: 0` (not normalised) — mirrored exactly.
pub fn compare_progress_recency(a: &WatchingProgressRecord, b: &WatchingProgressRecord) -> Ordering {
    a.last_updated_epoch_ms
        .cmp(&b.last_updated_epoch_ms)
        .then_with(|| a.season_number.unwrap_or(0).cmp(&b.season_number.unwrap_or(0)))
        .then_with(|| a.episode_number.unwrap_or(0).cmp(&b.episode_number.unwrap_or(0)))
        .then_with(|| a.last_position_ms.cmp(&b.last_position_ms))
        .then_with(|| a.is_completed.cmp(&b.is_completed))
        .then_with(|| a.identity_key.cmp(&b.identity_key))
        .then_with(|| a.video_id.cmp(&b.video_id))
}

fn max_by_recency<'a>(
    records: impl Iterator<Item = &'a WatchingProgressRecord>,
) -> Option<&'a WatchingProgressRecord> {
    // Kotlin maxWithOrNull returns the first maximal element.
    let mut best: Option<&WatchingProgressRecord> = None;
    for record in records {
        match best {
            None => best = Some(record),
            Some(cur) if compare_progress_recency(record, cur) == Ordering::Greater => {
                best = Some(record)
            }
            _ => {}
        }
    }
    best
}

/// Kotlin `matchesWatchingContent`: series-like on both sides compares
/// trimmed ids only; otherwise exact ref equality.
pub fn matches_watching_content(a: &WatchingContentRef, b: &WatchingContentRef) -> bool {
    let both_series = is_series_like_watching_type(Some(&a.media_type))
        && is_series_like_watching_type(Some(&b.media_type));
    if both_series {
        a.id.trim() == b.id.trim()
    } else {
        a == b
    }
}

/// Ports `resumeProgressForSeries`.
pub fn resume_progress_for_series<'a>(
    content: &WatchingContentRef,
    progress_records: &'a [WatchingProgressRecord],
) -> Option<&'a WatchingProgressRecord> {
    max_by_recency(
        progress_records
            .iter()
            .filter(|record| matches_watching_content(&record.content, content)),
    )
    .filter(|record| !record.is_completed)
}

/// Ports `continueWatchingProgressEntries`.
pub fn continue_watching_progress_entries(
    progress_records: &[WatchingProgressRecord],
    limit: i64,
    prefer_furthest_episode: bool,
) -> Vec<WatchingProgressRecord> {
    let (series_entries, non_series_entries): (Vec<_>, Vec<_>) =
        progress_records.iter().partition(|record| {
            is_series_like_watching_type(Some(&record.content.media_type))
                || (record.season_number.is_some() && record.episode_number.is_some())
        });

    // groupBy content.id.trim(), preserving first-encounter group order.
    let mut groups: Vec<(String, Vec<&WatchingProgressRecord>)> = Vec::new();
    for record in &series_entries {
        let key = record.content.id.trim().to_string();
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push(record),
            None => groups.push((key, vec![record])),
        }
    }
    let latest_per_series: Vec<WatchingProgressRecord> = groups
        .into_iter()
        .filter_map(|(_, members)| {
            select_series_resume_for_continue_watching(&members, prefer_furthest_episode)
        })
        .map(|r| r.clone())
        .collect();

    let mut combined: Vec<WatchingProgressRecord> = non_series_entries
        .into_iter()
        .cloned()
        .chain(latest_per_series)
        .filter(|record| !record.is_completed)
        .collect();
    // Kotlin sortedByDescending is stable.
    combined.sort_by(|a, b| b.last_updated_epoch_ms.cmp(&a.last_updated_epoch_ms));
    combined.truncate(limit.max(0) as usize);
    combined
}

/// Ports `selectSeriesResumeForContinueWatching`.
fn select_series_resume_for_continue_watching<'a>(
    entries: &[&'a WatchingProgressRecord],
    prefer_furthest_episode: bool,
) -> Option<&'a WatchingProgressRecord> {
    if !prefer_furthest_episode {
        return max_by_recency(entries.iter().copied());
    }

    let best_incomplete = entries
        .iter()
        .copied()
        .filter(|e| !e.is_completed && e.season_number.is_some() && e.episode_number.is_some());
    let Some(best_incomplete) = max_by_recency(best_incomplete) else {
        return max_by_recency(entries.iter().copied());
    };

    let resume_season = normalize_season_number(best_incomplete.season_number);
    let resume_ep = best_incomplete.episode_number.unwrap_or(0);
    let resume_time = best_incomplete.last_updated_epoch_ms;

    // A completion makes the resume stale only when it is at or after
    // the resume's position AND newer than the resume.
    let has_staleing_completion = entries.iter().any(|completed| {
        if !completed.is_completed
            || completed.season_number.is_none()
            || completed.episode_number.is_none()
        {
            return false;
        }
        let cs = normalize_season_number(completed.season_number);
        let ce = completed.episode_number.unwrap_or(0);
        let at_or_after = cs > resume_season || (cs == resume_season && ce >= resume_ep);
        at_or_after && completed.last_updated_epoch_ms > resume_time
    });

    if has_staleing_completion {
        max_by_recency(entries.iter().copied())
    } else {
        Some(best_incomplete)
    }
}

/// Ports `shouldPreferResume`.
pub fn should_prefer_resume(
    resume_record: Option<&WatchingProgressRecord>,
    latest_completed_episode: Option<&WatchingCompletedEpisode>,
    prefer_furthest_episode: bool,
) -> bool {
    let Some(resume_record) = resume_record else {
        return false;
    };
    let Some(latest_completed_episode) = latest_completed_episode else {
        return true;
    };

    if prefer_furthest_episode {
        let resume_season = normalize_season_number(resume_record.season_number);
        let resume_ep = resume_record.episode_number.unwrap_or(0);
        let completed_season =
            normalize_season_number(Some(latest_completed_episode.season_number));
        let completed_ep = latest_completed_episode.episode_number;

        let completion_at_or_after_resume = completed_season > resume_season
            || (completed_season == resume_season && completed_ep >= resume_ep);
        if !completion_at_or_after_resume {
            return true;
        }
    }

    resume_record.last_updated_epoch_ms > latest_completed_episode.marked_at_epoch_ms
}

/// Ports `buildPlaybackVideoId`.
pub fn build_playback_video_id(
    content: &WatchingContentRef,
    season_number: Option<i64>,
    episode_number: Option<i64>,
    fallback_video_id: Option<&str>,
) -> String {
    if season_number.is_some() && episode_number.is_some() {
        format!(
            "{}:{}:{}",
            content.id,
            season_number.unwrap_or(0),
            episode_number.unwrap_or(0)
        )
    } else {
        match fallback_video_id {
            Some(f) if !f.trim().is_empty() => f.to_string(),
            _ => content.id.clone(),
        }
    }
}

fn episode_sort_key(episode: &WatchingReleasedEpisode) -> (i64, i64) {
    (
        normalize_season_number(episode.season_number),
        episode.episode_number.unwrap_or(0),
    )
}

/// Ports `nextReleasedEpisodeAfter`.
pub fn next_released_episode_after(
    content: &WatchingContentRef,
    episodes: &[WatchingReleasedEpisode],
    season_number: Option<i64>,
    episode_number: Option<i64>,
    show_unaired_next_up: bool,
    ctx: &ReleaseContext,
) -> Option<WatchingReleasedEpisode> {
    let mut sorted: Vec<WatchingReleasedEpisode> = episodes.to_vec();
    sorted.sort_by(|a, b| episode_sort_key(a).cmp(&episode_sort_key(b)));

    let watched_video_id = build_playback_video_id(content, season_number, episode_number, None);
    let mut watched_index = sorted.iter().position(|episode| {
        build_playback_video_id(
            content,
            episode.season_number,
            episode.episode_number,
            Some(&episode.video_id),
        ) == watched_video_id
    });

    // Anime fallback: absolute numbering on the seed vs multi-season addon.
    if watched_index.is_none() {
        if let (Some(season), Some(episode)) = (season_number, episode_number) {
            let main_episodes: Vec<&WatchingReleasedEpisode> = sorted
                .iter()
                .filter(|e| normalize_season_number(e.season_number) > 0)
                .collect();
            let addon_seasons: Vec<i64> = {
                let mut seasons: Vec<i64> = main_episodes
                    .iter()
                    .map(|e| normalize_season_number(e.season_number))
                    .collect();
                seasons.sort();
                seasons.dedup();
                seasons
            };
            if season == 1 && addon_seasons.len() > 1 && episode > 0 {
                let global_index = (episode - 1) as usize;
                if global_index < main_episodes.len() {
                    // Kotlin indexOf: first equal element.
                    watched_index = sorted
                        .iter()
                        .position(|e| *e == *main_episodes[global_index]);
                }
            }
        }
    }

    let watched_index = watched_index?;
    let watched_episode_season = sorted[watched_index].season_number;
    sorted
        .iter()
        .skip(watched_index + 1)
        .filter(|episode| {
            should_surface_next_episode(
                watched_episode_season,
                episode.season_number,
                episode.released_date.as_deref(),
                show_unaired_next_up,
                episode.available,
                ctx,
            )
        })
        .find(|episode| normalize_season_number(episode.season_number) > 0)
        .cloned()
}

/// Ports `firstReleasedEpisode`.
fn first_released_episode(
    episodes: &[WatchingReleasedEpisode],
    default_video_id: Option<&str>,
    ctx: &ReleaseContext,
) -> Option<WatchingReleasedEpisode> {
    let mut sorted: Vec<WatchingReleasedEpisode> = episodes.to_vec();
    sorted.sort_by(|a, b| episode_sort_key(a).cmp(&episode_sort_key(b)));
    let released: Vec<&WatchingReleasedEpisode> = sorted
        .iter()
        .filter(|episode| {
            is_released_by(episode.released_date.as_deref(), episode.available, ctx)
        })
        .collect();
    if let Some(video_id) = default_video_id {
        if let Some(found) = released.iter().find(|e| e.video_id == video_id) {
            return Some((*found).clone());
        }
    }
    if let Some(found) = released
        .iter()
        .find(|e| normalize_season_number(e.season_number) > 0)
    {
        return Some((*found).clone());
    }
    released.first().map(|e| (*e).clone())
}

fn action_for_episode(
    content: &WatchingContentRef,
    episode: &WatchingReleasedEpisode,
    kind: WatchingActionKind,
    is_watch_again: bool,
    resume_position_ms: Option<i64>,
) -> WatchingSeriesPrimaryAction {
    WatchingSeriesPrimaryAction {
        kind,
        video_id: build_playback_video_id(
            content,
            episode.season_number,
            episode.episode_number,
            Some(&episode.video_id),
        ),
        season_number: episode.season_number,
        episode_number: episode.episode_number,
        episode_title: episode.title.clone(),
        episode_thumbnail: episode.thumbnail.clone(),
        resume_position_ms,
        is_watch_again,
    }
}

/// What the detail Play action does with an open rewatch run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewatchPlayAction {
    Keep,
    Advance,
    Reject,
}

/// Ports `rewatchPlayActionFor`.
pub fn rewatch_play_action_for(
    run_marked_at_epoch_ms: i64,
    expected_next_season: Option<i64>,
    expected_next_episode: Option<i64>,
    latest_mark_season: Option<i64>,
    latest_mark_episode: Option<i64>,
    latest_marked_at_epoch_ms: i64,
) -> RewatchPlayAction {
    let Some(next_season) = expected_next_season else {
        return RewatchPlayAction::Reject;
    };
    let Some(next_episode) = expected_next_episode else {
        return RewatchPlayAction::Reject;
    };
    let Some(mark_season) = latest_mark_season else {
        return RewatchPlayAction::Keep;
    };
    let Some(mark_episode) = latest_mark_episode else {
        return RewatchPlayAction::Keep;
    };
    if run_marked_at_epoch_ms <= 0 {
        return RewatchPlayAction::Keep;
    }
    if latest_marked_at_epoch_ms <= run_marked_at_epoch_ms {
        return RewatchPlayAction::Keep;
    }
    let past_the_step = mark_season > next_season
        || (mark_season == next_season && mark_episode > next_episode);
    if past_the_step {
        return RewatchPlayAction::Reject;
    }
    let on_the_step = mark_season == next_season && mark_episode == next_episode;
    if on_the_step {
        RewatchPlayAction::Advance
    } else {
        RewatchPlayAction::Keep
    }
}

/// Ports `latestCompletedCanonicalMark`: newest completed (season,
/// episode, epochMs) across watched + progress records.
fn latest_completed_canonical_mark(
    content: &WatchingContentRef,
    progress_records: &[WatchingProgressRecord],
    watched_records: &[WatchingWatchedRecord],
) -> Option<(i64, i64, i64)> {
    // Insertion-ordered (season, episode) -> max time map, like Kotlin buildMap.
    let mut marks: Vec<((i64, i64), i64)> = Vec::new();
    let put = |season: i64, episode: i64, at: i64, marks: &mut Vec<((i64, i64), i64)>| {
        match marks.iter_mut().find(|(pos, _)| *pos == (season, episode)) {
            Some((_, time)) => *time = (*time).max(at),
            None => marks.push(((season, episode), at)),
        }
    };
    for record in watched_records {
        if !matches_watching_content(&record.content, content) {
            continue;
        }
        if let (Some(season), Some(episode)) = (record.season_number, record.episode_number) {
            put(season, episode, record.marked_at_epoch_ms, &mut marks);
        }
    }
    for record in progress_records {
        if !record.is_completed || !matches_watching_content(&record.content, content) {
            continue;
        }
        if let (Some(season), Some(episode)) = (record.season_number, record.episode_number) {
            put(season, episode, record.last_updated_epoch_ms, &mut marks);
        }
    }
    // Kotlin maxByOrNull: first maximal element wins ties.
    let mut best: Option<((i64, i64), i64)> = None;
    for candidate in marks {
        match best {
            None => best = Some(candidate),
            Some((_, best_time)) if candidate.1 > best_time => best = Some(candidate),
            _ => {}
        }
    }
    best.map(|((season, episode), at)| (season, episode, at))
}

/// Parameters for [`decide_series_primary_action`] (Kotlin defaults:
/// preferFurthest=true, showUnaired=false, allowRewatch=false).
pub struct DecideSeriesActionParams<'a> {
    pub content: WatchingContentRef,
    pub episodes: &'a [WatchingReleasedEpisode],
    pub progress_records: &'a [WatchingProgressRecord],
    pub watched_records: &'a [WatchingWatchedRecord],
    pub ctx: &'a ReleaseContext<'a>,
    pub prefer_furthest_episode: bool,
    pub show_unaired_next_up: bool,
    pub default_video_id: Option<String>,
    pub allow_rewatch: bool,
    pub rewatch_season_number: Option<i64>,
    pub rewatch_episode_number: Option<i64>,
    pub rewatch_marked_at_epoch_ms: i64,
}

impl<'a> DecideSeriesActionParams<'a> {
    pub fn new(
        content: WatchingContentRef,
        episodes: &'a [WatchingReleasedEpisode],
        progress_records: &'a [WatchingProgressRecord],
        watched_records: &'a [WatchingWatchedRecord],
        ctx: &'a ReleaseContext<'a>,
    ) -> Self {
        Self {
            content,
            episodes,
            progress_records,
            watched_records,
            ctx,
            prefer_furthest_episode: true,
            show_unaired_next_up: false,
            default_video_id: None,
            allow_rewatch: false,
            rewatch_season_number: None,
            rewatch_episode_number: None,
            rewatch_marked_at_epoch_ms: 0,
        }
    }
}

/// Ports `decideSeriesPrimaryAction` (minus the label; see module doc).
pub fn decide_series_primary_action(
    params: &DecideSeriesActionParams,
) -> Option<WatchingSeriesPrimaryAction> {
    let content = &params.content;
    let resume_record = resume_progress_for_series(content, params.progress_records);
    let latest_completed_episode = crate::policies::latest_completed_series_episode(
        content,
        params.progress_records,
        params.watched_records,
        params.prefer_furthest_episode,
    );

    // Rewatch run handling.
    if let (Some(rewatch_season), Some(rewatch_episode)) =
        (params.rewatch_season_number, params.rewatch_episode_number)
    {
        let expected_next = next_released_episode_after(
            content,
            params.episodes,
            Some(rewatch_season),
            Some(rewatch_episode),
            params.show_unaired_next_up,
            params.ctx,
        );
        let latest_mark = latest_completed_canonical_mark(
            content,
            params.progress_records,
            params.watched_records,
        );
        let (mark_season, mark_episode, mark_at) = match latest_mark {
            Some((s, e, at)) => (Some(s), Some(e), at),
            None => (None, None, 0),
        };
        let action = rewatch_play_action_for(
            params.rewatch_marked_at_epoch_ms,
            expected_next.as_ref().and_then(|e| e.season_number),
            expected_next.as_ref().and_then(|e| e.episode_number),
            mark_season,
            mark_episode,
            mark_at,
        );
        let run_episode = match action {
            RewatchPlayAction::Keep => expected_next,
            RewatchPlayAction::Advance => expected_next.and_then(|next| {
                next_released_episode_after(
                    content,
                    params.episodes,
                    next.season_number,
                    next.episode_number,
                    params.show_unaired_next_up,
                    params.ctx,
                )
            }),
            RewatchPlayAction::Reject => None,
        };
        if let Some(run_episode) = run_episode {
            let run_progress = params
                .progress_records
                .iter()
                .find(|record| {
                    matches_watching_content(&record.content, content)
                        && record.season_number == run_episode.season_number
                        && record.episode_number == run_episode.episode_number
                        && !record.is_completed
                        && record.last_position_ms > 0
                });
            let (kind, resume_position_ms) = match run_progress {
                Some(p) => (WatchingActionKind::Resume, Some(p.last_position_ms)),
                None => (WatchingActionKind::UpNext, None),
            };
            return Some(action_for_episode(
                content,
                &run_episode,
                kind,
                false,
                resume_position_ms,
            ));
        }
    }

    let prefer_resume = should_prefer_resume(
        resume_record,
        latest_completed_episode.as_ref(),
        params.prefer_furthest_episode,
    );
    if prefer_resume {
        if let Some(record) = resume_record {
            return Some(WatchingSeriesPrimaryAction {
                kind: WatchingActionKind::Resume,
                video_id: record.video_id.clone(),
                season_number: record.season_number,
                episode_number: record.episode_number,
                episode_title: record.episode_title.clone(),
                episode_thumbnail: record.episode_thumbnail.clone(),
                resume_position_ms: Some(record.last_position_ms),
                is_watch_again: false,
            });
        }
    }

    let next_episode = if let Some(completed) = &latest_completed_episode {
        next_released_episode_after(
            content,
            params.episodes,
            Some(completed.season_number),
            Some(completed.episode_number),
            params.show_unaired_next_up,
            params.ctx,
        )
    } else {
        first_released_episode(
            params.episodes,
            params.default_video_id.as_deref(),
            params.ctx,
        )
    };

    if let Some(next_episode) = next_episode {
        let kind = if latest_completed_episode.is_some() {
            WatchingActionKind::UpNext
        } else {
            WatchingActionKind::Play
        };
        return Some(action_for_episode(content, &next_episode, kind, false, None));
    }

    // Watched to the last episode: offer Watch Again only when allowed.
    if latest_completed_episode.is_none() || !params.allow_rewatch {
        return None;
    }
    let first_episode = first_released_episode(params.episodes, None, params.ctx);
    first_episode.map(|episode| {
        action_for_episode(
            content,
            &episode,
            WatchingActionKind::WatchAgain,
            true,
            None,
        )
    })
}
