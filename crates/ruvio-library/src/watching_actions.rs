//! `WatchingActions` watched-side orchestration. Ports the watched
//! half of `features/watching/application/WatchingActions.kt`:
//! poster/episode/season toggles (with progress clearing in both
//! directions), series reconciliation, and the playback-completion
//! cascade into watched marks.
//!
//! The clearing side effect goes through [`ProgressClearHook`];
//! step 3 wires the real `WatchProgressRepository` behind it
//! (`WatchProgressClearHook`), and completion cascades from
//! playback upserts enter through
//! [`WatchingActions::record_playback_progress`].
//! Meta fetching stays shell-side: callers pass the fetched
//! `MetaDetails` (or `None` when the fetch failed), exactly the
//! branch points Kotlin's `MetaDetailsRepository.fetch` produces.

use std::sync::Arc;

use async_trait::async_trait;
use ruvio_models::{
    ContinueWatchingItem, MetaDetails, MetaPreview, MetaVideo, WatchProgressEntry, WatchedItem,
};

use crate::continue_watching::CLOUD_LIBRARY_CONTENT_TYPE;
use crate::policies::is_released_by;
use crate::release_dates::ReleaseContext;
use crate::watched::{
    episode_playback_id, is_episodic_type, meta_released_main_season_episodes,
    preview_to_watched_item,
    to_episode_watched_item, to_series_watched_item,
};
use crate::watched_repository::{
    watched_item_from_progress_entry, ProfileToken, WatchedError, WatchedRepository,
    WatchedResult,
};
use crate::watch_progress_repository::{
    PlaybackProgressInput, UpsertOutcome, WatchProgressRepository,
};

/// Progress-clearing side effect of watched toggles (the real
/// `WatchProgressRepository` is wired behind this in step 3).
#[async_trait]
pub trait ProgressClearHook: Send + Sync {
    async fn clear_progress(
        &self,
        video_ids: &[String],
        parent_meta_id: &str,
    ) -> Result<(), WatchedError>;
}

/// No-op hook (tests that don't assert clears).
#[derive(Debug, Default)]
pub struct NoopProgressClearHook;

#[async_trait]
impl ProgressClearHook for NoopProgressClearHook {
    async fn clear_progress(
        &self,
        _video_ids: &[String],
        _parent_meta_id: &str,
    ) -> Result<(), WatchedError> {
        Ok(())
    }
}

/// Watched-side application actions over [`WatchedRepository`].
pub struct WatchingActions {
    watched: Arc<WatchedRepository>,
    progress_clear: Arc<dyn ProgressClearHook>,
}

impl WatchingActions {
    pub fn new(watched: Arc<WatchedRepository>, progress_clear: Arc<dyn ProgressClearHook>) -> Self {
        Self { watched, progress_clear }
    }

    /// Seriestoggle from a poster preview. `meta` is the fetched
    /// details (`None` = fetch failed — Kotlin's null-meta branches).
    pub async fn toggle_poster_watched(
        &self,
        token: &ProfileToken,
        preview: &MetaPreview,
        meta: Option<&MetaDetails>,
        ctx: &ReleaseContext<'_>,
    ) -> WatchedResult<()> {
        if !is_episodic_type(Some(&preview.media_type)) {
            let item = preview_to_watched_item(preview, 0);
            return self.watched.toggle_watched(token, &item).await;
        }

        let currently_watched = self.watched.is_watched(&preview.id, &preview.media_type, None, None)
            || self
                .watched
                .is_fully_watched_series(&preview.id, &preview.media_type);
        let Some(meta) = meta else {
            if currently_watched {
                let item = preview_to_watched_item(preview, 0);
                self.watched.unmark_watched(token, std::slice::from_ref(&item)).await?;
                self.watched
                    .update_fully_watched_series(token, &preview.id, &preview.media_type, false)
                    .await?;
            }
            return Ok(());
        };

        let released_main = meta_released_main_season_episodes(meta, ctx);
        if released_main.is_empty() {
            if currently_watched {
                let item = to_series_watched_item(meta, 0);
                self.watched.unmark_watched(token, std::slice::from_ref(&item)).await?;
                self.watched
                    .update_fully_watched_series(token, &meta.id, &meta.media_type, false)
                    .await?;
            }
            return Ok(());
        }

        let mut series_items = vec![to_series_watched_item(meta, 0)];
        series_items.extend(
            released_main
                .iter()
                .map(|video| to_episode_watched_item(meta, video, 0)),
        );
        let video_ids: Vec<String> = released_main
            .iter()
            .map(|video| episode_playback_id(meta, video))
            .collect();

        if currently_watched {
            self.watched.unmark_watched(token, &series_items).await?;
            self.progress_clear.clear_progress(&video_ids, &meta.id).await?;
            self.watched
                .update_fully_watched_series(token, &meta.id, &meta.media_type, false)
                .await?;
        } else {
            self.watched.mark_watched(token, &series_items).await?;
            self.watched
                .update_fully_watched_series(token, &meta.id, &meta.media_type, true)
                .await?;
            self.progress_clear.clear_progress(&video_ids, &meta.id).await?;
        }
        Ok(())
    }

    /// Single-episode toggle: mark/unmark, clear its progress either
    /// way, then reconcile the series state.
    pub async fn toggle_episode_watched(
        &self,
        token: &ProfileToken,
        meta: &MetaDetails,
        episode: &MetaVideo,
        is_currently_watched: bool,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<()> {
        let item = to_episode_watched_item(meta, episode, 0);
        if is_currently_watched {
            self.watched.unmark_watched(token, std::slice::from_ref(&item)).await?;
        } else {
            self.watched.mark_watched(token, std::slice::from_ref(&item)).await?;
        }
        let video_id = episode_playback_id(meta, episode);
        self.progress_clear
            .clear_progress(&[video_id], &meta.id)
            .await?;
        self.reconcile_series_watched_state(token, meta, ctx, is_episode_completed)
            .await?;
        Ok(())
    }

    /// "Mark previous episodes" toggle (Kotlin delegates to the
    /// shared batch path).
    pub async fn toggle_previous_episodes_watched(
        &self,
        token: &ProfileToken,
        meta: &MetaDetails,
        episodes: &[MetaVideo],
        are_currently_watched: bool,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<()> {
        self.toggle_episodes_watched(
            token,
            meta,
            episodes,
            are_currently_watched,
            ctx,
            is_episode_completed,
        )
        .await
    }

    /// Whole-season toggle (same shared batch path as previous).
    pub async fn toggle_season_watched(
        &self,
        token: &ProfileToken,
        meta: &MetaDetails,
        episodes: &[MetaVideo],
        are_currently_watched: bool,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<()> {
        self.toggle_episodes_watched(
            token,
            meta,
            episodes,
            are_currently_watched,
            ctx,
            is_episode_completed,
        )
        .await
    }

    async fn toggle_episodes_watched(
        &self,
        token: &ProfileToken,
        meta: &MetaDetails,
        episodes: &[MetaVideo],
        are_currently_watched: bool,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<()> {
        if episodes.is_empty() {
            return Ok(());
        }
        let items: Vec<_> = episodes
            .iter()
            .map(|video| to_episode_watched_item(meta, video, 0))
            .collect();
        if are_currently_watched {
            self.watched.unmark_watched(token, &items).await?;
        } else {
            self.watched.mark_watched(token, &items).await?;
        }
        let video_ids: Vec<String> = episodes
            .iter()
            .map(|video| episode_playback_id(meta, video))
            .collect();
        self.progress_clear.clear_progress(&video_ids, &meta.id).await?;
        self.reconcile_series_watched_state(token, meta, ctx, is_episode_completed)
            .await?;
        Ok(())
    }

    /// Series reconciliation entry point (Kotlin
    /// `WatchingActions.reconcileSeriesWatchedState`); the
    /// episode-completed predicate is progress-repository backed
    /// from step 3 (passed in here).
    pub async fn reconcile_series_watched_state(
        &self,
        token: &ProfileToken,
        meta: &MetaDetails,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<bool> {
        if !is_episodic_type(Some(&meta.media_type)) {
            return Ok(false);
        }
        self.watched
            .reconcile_series_watched_state(token, meta, ctx, is_episode_completed)
            .await
    }

    /// Playback cascade (Kotlin `onProgressEntryUpdated`): ignores
    /// non-completed entries; completed entries mark watched with
    /// tracker mirroring skipped, then (episodes only, remote
    /// syncing) reconcile the series from the fetched meta.
    pub async fn on_progress_entry_updated(
        &self,
        token: &ProfileToken,
        entry: &WatchProgressEntry,
        sync_remote: bool,
        meta: Option<&MetaDetails>,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<()> {
        if !entry.is_completed {
            return Ok(());
        }
        let item = watched_item_from_progress_entry(entry);
        self.watched
            .mark_watched_from_playback_completion(token, &item, sync_remote)
            .await?;
        if !sync_remote || !entry.is_episode() {
            return Ok(());
        }
        if let Some(meta) = meta {
            self.reconcile_series_watched_state(token, meta, ctx, is_episode_completed)
                .await?;
        }
        Ok(())
    }

    /// Playback upsert + completion cascade (Kotlin
    /// `WatchProgressRepository.upsert` calling
    /// `WatchingActions.onProgressEntryUpdated`, :1482-1489 and the
    /// no-duration special case :1463-1467). The progress write
    /// itself lives in [`WatchProgressRepository`]; this performs
    /// the watched-side cascade the outcome calls for. `token` is
    /// the watched repository token.
    pub async fn record_playback_progress(
        &self,
        token: &ProfileToken,
        progress: &WatchProgressRepository,
        input: &PlaybackProgressInput,
        persist: bool,
        sync_remote: bool,
        meta: Option<&MetaDetails>,
        ctx: &ReleaseContext<'_>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<UpsertOutcome> {
        let outcome = progress
            .upsert_playback_progress(input, persist, sync_remote)
            .await
            .map_err(|e| match e {
                crate::watch_progress_repository::ProgressError::Store(store_error) => {
                    WatchedError::Store(store_error)
                }
                crate::watch_progress_repository::ProgressError::PayloadUnreadable(key) => {
                    WatchedError::PayloadUnreadable(key)
                }
            })?;
        let cascade_entry = match &outcome {
            UpsertOutcome::Stored { entry, cascade_to_watched } if *cascade_to_watched => {
                Some(entry.clone())
            }
            UpsertOutcome::CompletedCleared { entry } => Some(entry.clone()),
            _ => None,
        };
        if let Some(entry) = cascade_entry {
            self.on_progress_entry_updated(token, &entry, sync_remote, meta, ctx, is_episode_completed)
                .await?;
        }
        Ok(outcome)
    }

    /// Continue-watching "mark watched" (Kotlin
    /// `markContinueWatchingWatched`, WatchingActions.kt:188-198):
    /// the [`can_mark_watched`] guard refuses silently; otherwise
    /// the public watched mark lands (clearing dismissed keys via
    /// the repository hook), the item's progress is cleared, and
    /// episodic types reconcile from the caller-fetched meta
    /// (`None` mirrors a failed fetch). Returns whether the item
    /// was marked.
    pub async fn mark_continue_watching_watched(
        &self,
        token: &ProfileToken,
        item: &ContinueWatchingItem,
        ctx: &ReleaseContext<'_>,
        meta: Option<&MetaDetails>,
        is_episode_completed: &dyn Fn(&MetaVideo) -> bool,
    ) -> WatchedResult<bool> {
        if !can_mark_watched(item, ctx) {
            return Ok(false);
        }
        let watched_item = continue_watching_item_to_watched_item(item, 0);
        self.watched
            .mark_watched(token, std::slice::from_ref(&watched_item))
            .await?;
        self.progress_clear
            .clear_progress(&[item.video_id.clone()], &item.parent_meta_id)
            .await?;
        if is_episodic_type(Some(&item.parent_meta_type)) {
            if let Some(meta) = meta {
                self.reconcile_series_watched_state(token, meta, ctx, is_episode_completed)
                    .await?;
            }
        }
        Ok(true)
    }
}

/// Ports `ContinueWatchingItem.canMarkWatched`
/// (WatchingActions.kt:227-232): cloud items can never be marked;
/// next-up items only once released (`available` is Kotlin's
/// default `true` here).
pub fn can_mark_watched(item: &ContinueWatchingItem, ctx: &ReleaseContext<'_>) -> bool {
    !item
        .parent_meta_type
        .eq_ignore_ascii_case(CLOUD_LIBRARY_CONTENT_TYPE)
        && (!item.is_next_up || is_released_by(item.released.as_deref(), true, ctx))
}

/// Ports `ContinueWatchingItem.toWatchedItem`
/// (WatchingActions.kt:235-243): same shape the details screen
/// builds, so tracker sync takes the same path. Name falls back
/// to the series title when the episode title is blank; poster
/// is thumbnail → background → poster (null-coalescing only).
pub fn continue_watching_item_to_watched_item(
    item: &ContinueWatchingItem,
    marked_at_epoch_ms: i64,
) -> WatchedItem {
    WatchedItem {
        id: item.parent_meta_id.clone(),
        media_type: item.parent_meta_type.clone(),
        name: item
            .episode_title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| item.title.clone()),
        poster: item
            .episode_thumbnail
            .clone()
            .or_else(|| item.background.clone())
            .or_else(|| item.poster.clone()),
        season: item.season_number,
        episode: item.episode_number,
        video_id: Some(item.video_id.clone()),
        marked_at_epoch_ms,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watched::{preview_to_watched_item, to_series_watched_item};
    use crate::watched_repository::WatchedRepository;
    use ruvio_config::{Clock, ManualClock};
    use ruvio_models::{MetaPreview, MetaVideo};
    use ruvio_storage::MemoryStore;
    use std::sync::{Mutex as StdMutex};

    const NOW: i64 = 1_704_840_000_000; // 2024-01-10T00:00:00Z

    #[derive(Debug, Default)]
    struct RecordingClearHook {
        calls: StdMutex<Vec<(Vec<String>, String)>>,
    }

    #[async_trait]
    impl ProgressClearHook for RecordingClearHook {
        async fn clear_progress(
            &self,
            video_ids: &[String],
            parent_meta_id: &str,
        ) -> Result<(), WatchedError> {
            self.calls
                .lock()
                .unwrap()
                .push((video_ids.to_vec(), parent_meta_id.to_string()));
            Ok(())
        }
    }

    fn sut() -> (
        WatchingActions,
        Arc<WatchedRepository>,
        Arc<RecordingClearHook>,
    ) {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(NOW));
        let store: Arc<dyn ruvio_storage::KeyValueStore> = Arc::new(MemoryStore::new());
        let repo = Arc::new(WatchedRepository::new(store, clock, 1));
        let hook = Arc::new(RecordingClearHook::default());
        let actions = WatchingActions::new(repo.clone(), hook.clone());
        (actions, repo, hook)
    }

    async fn token(repo: &WatchedRepository) -> ProfileToken {
        repo.ensure_loaded().await.expect("load");
        repo.token()
    }

    fn ctx() -> ReleaseContext<'static> {
        ReleaseContext::utc("2024-01-10", NOW)
    }

    fn video(id: &str, season: i64, episode: i64, released: &str) -> MetaVideo {
        MetaVideo {
            id: id.to_string(),
            title: Some(format!("Episode {episode}")),
            season: Some(season),
            episode: Some(episode),
            released: Some(released.to_string()),
            ..Default::default()
        }
    }

    fn series_meta(videos: Vec<MetaVideo>) -> MetaDetails {
        MetaDetails {
            id: "tt-show".to_string(),
            media_type: "series".to_string(),
            name: "Show".to_string(),
            poster: Some("poster.jpg".to_string()),
            videos,
            ..Default::default()
        }
    }

    fn series_preview() -> MetaPreview {
        MetaPreview {
            id: "tt-show".to_string(),
            media_type: "series".to_string(),
            name: "Show".to_string(),
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors WatchingActions.kt:29
    // (`togglePosterWatched` meta-null / no-released-episodes branches;
    // design §4.1, §5 "series poster toggled with meta fetch failing").
    #[tokio::test]
    async fn poster_toggle_meta_missing_paths() {
        let (actions, repo, hook) = sut();
        let token = token(&repo).await;
        let preview = series_preview();

        // Meta fetch failed + not watched: mark is a no-op.
        actions
            .toggle_poster_watched(&token, &preview, None, &ctx())
            .await
            .expect("toggle");
        assert!(!repo.is_watched("tt-show", "series", None, None));
        assert!(hook.calls.lock().unwrap().is_empty());

        // Meta fetch failed + currently watched: series item and
        // fully-watched flag cleared only (no progress clearing).
        repo.mark_watched(&token, &[preview_to_watched_item(&preview, 0)])
            .await
            .expect("mark");
        repo.update_fully_watched_series(&token, "tt-show", "series", true)
            .await
            .expect("fully");
        actions
            .toggle_poster_watched(&token, &preview, None, &ctx())
            .await
            .expect("toggle");
        assert!(!repo.is_watched("tt-show", "series", None, None));
        assert!(!repo.is_fully_watched_series("tt-show", "series"));
        assert!(hook.calls.lock().unwrap().is_empty());

        // Meta present but no released main-season episodes:
        // currently watched → series item + fully cleared only.
        repo.mark_watched(&token, &[preview_to_watched_item(&preview, 0)])
            .await
            .expect("mark again");
        let future_meta = series_meta(vec![video("ep1", 1, 1, "2024-03-01")]);
        actions
            .toggle_poster_watched(&token, &preview, Some(&future_meta), &ctx())
            .await
            .expect("toggle");
        assert!(!repo.is_watched("tt-show", "series", None, None));
        assert!(hook.calls.lock().unwrap().is_empty());

        // Happy path: mark writes series + released episodes +
        // fully-watched, and clears their progress.
        let meta = series_meta(vec![
            video("ep1", 1, 1, "2024-01-01"),
            video("ep2", 1, 2, "2024-01-02"),
            video("ep3", 1, 3, "2024-03-01"), // unaired: excluded
        ]);
        actions
            .toggle_poster_watched(&token, &preview, Some(&meta), &ctx())
            .await
            .expect("toggle mark");
        assert!(repo.is_watched("tt-show", "series", None, None));
        assert!(repo.is_watched("tt-show", "series", Some(1), Some(1)));
        assert!(repo.is_watched("tt-show", "series", Some(1), Some(2)));
        assert!(!repo.is_watched("tt-show", "series", Some(1), Some(3)));
        assert!(repo.is_fully_watched_series("tt-show", "series"));
        assert_eq!(
            hook.calls.lock().unwrap().clone(),
            vec![(vec!["tt-show:1:1".to_string(), "tt-show:1:2".to_string()], "tt-show".to_string())]
        );

        // Toggle back off: everything cleared, progress cleared again.
        actions
            .toggle_poster_watched(&token, &preview, Some(&meta), &ctx())
            .await
            .expect("toggle unmark");
        assert!(!repo.is_watched("tt-show", "series", None, None));
        assert!(!repo.is_watched("tt-show", "series", Some(1), Some(1)));
        assert!(!repo.is_fully_watched_series("tt-show", "series"));
        assert_eq!(hook.calls.lock().unwrap().len(), 2);
    }

    // NOT execution-compared — mirrors WatchingActions.kt:95
    // (`toggleEpisodeWatched` clears progress in both directions).
    #[tokio::test]
    async fn episode_toggle_clears_progress_both_directions() {
        let (actions, repo, hook) = sut();
        let token = token(&repo).await;
        let e1 = video("ep1", 1, 1, "2024-01-01");
        let e2 = video("ep2", 1, 2, "2024-01-01");
        let meta = series_meta(vec![e1.clone(), e2.clone()]);

        actions
            .toggle_episode_watched(&token, &meta, &e1, false, &ctx(), &|_| false)
            .await
            .expect("mark ep");
        assert!(repo.is_watched("tt-show", "series", Some(1), Some(1)));
        assert_eq!(
            hook.calls.lock().unwrap().clone(),
            vec![(vec!["tt-show:1:1".to_string()], "tt-show".to_string())]
        );

        actions
            .toggle_episode_watched(&token, &meta, &e1, true, &ctx(), &|_| false)
            .await
            .expect("unmark ep");
        assert!(!repo.is_watched("tt-show", "series", Some(1), Some(1)));
        assert_eq!(hook.calls.lock().unwrap().len(), 2);

        // Season batch toggle marks both and clears both progress ids.
        actions
            .toggle_season_watched(&token, &meta, &[e1.clone(), e2.clone()], false, &ctx(), &|_| false)
            .await
            .expect("season mark");
        assert!(repo.is_watched("tt-show", "series", Some(1), Some(1)));
        assert!(repo.is_watched("tt-show", "series", Some(1), Some(2)));
        let calls = hook.calls.lock().unwrap().clone();
        assert_eq!(
            calls.last().expect("last call").0,
            vec!["tt-show:1:1".to_string(), "tt-show:1:2".to_string()]
        );
    }

    #[tokio::test]
    async fn progress_completion_cascade_marks_watched() {
        let (actions, repo, _hook) = sut();
        let token = token(&repo).await;
        let meta = series_meta(vec![
            video("ep1", 1, 1, "2024-01-01"),
            video("ep2", 1, 2, "2024-01-01"),
        ]);
        let entry = WatchProgressEntry {
            parent_meta_id: "tt-show".to_string(),
            parent_meta_type: "series".to_string(),
            title: "Show".to_string(),
            season_number: Some(1),
            episode_number: Some(1),
            is_completed: true,
            last_updated_epoch_ms: 424242,
            ..Default::default()
        };
        actions
            .on_progress_entry_updated(&token, &entry, false, None, &ctx(), &|_| false)
            .await
            .expect("cascade");
        assert!(repo.is_watched("tt-show", "series", Some(1), Some(1)));

        // Non-completed entries never mark.
        let open = WatchProgressEntry { is_completed: false, episode_number: Some(2), ..entry.clone() };
        actions
            .on_progress_entry_updated(&token, &open, false, None, &ctx(), &|_| false)
            .await
            .expect("no cascade");
        assert!(!repo.is_watched("tt-show", "series", Some(1), Some(2)));

        // Completed episode + meta + sync: series reconciles to
        // fully-watched once the second episode completes too.
        let entry2 = WatchProgressEntry { episode_number: Some(2), ..entry.clone() };
        actions
            .on_progress_entry_updated(&token, &entry2, true, Some(&meta), &ctx(), &|_| false)
            .await
            .expect("cascade 2");
        assert!(repo.is_fully_watched_series("tt-show", "series"));
        assert!(repo.is_watched("tt-show", "series", None, None));
    }
    fn progress_sut() -> Arc<crate::watch_progress_repository::WatchProgressRepository> {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(NOW));
        let store: Arc<dyn ruvio_storage::KeyValueStore> = Arc::new(MemoryStore::new());
        Arc::new(crate::watch_progress_repository::WatchProgressRepository::new(store, clock, 1))
    }

    fn playback_input(video_id: &str, episode: i64, position_ms: i64, duration_ms: i64, ended: bool) -> PlaybackProgressInput {
        PlaybackProgressInput {
            target_profile_id: 1,
            content_type: "series".to_string(),
            parent_meta_id: "tt-show".to_string(),
            parent_meta_type: "series".to_string(),
            video_id: video_id.to_string(),
            title: "Show".to_string(),
            season_number: Some(1),
            episode_number: Some(episode),
            position_ms,
            duration_ms,
            is_ended: ended,
            ..Default::default()
        }
    }

    // NOT execution-compared — step-3 wiring: the real
    // WatchProgressRepository behind ProgressClearHook removes
    // actual progress rows on watched toggles in both directions
    // (mirrors WatchingActions.kt:95 via clearProgress).
    #[tokio::test]
    async fn watched_toggles_clear_real_progress_both_directions() {
        use crate::watch_progress_repository::WatchProgressClearHook;
        let progress = progress_sut();
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(NOW));
        let store: Arc<dyn ruvio_storage::KeyValueStore> = Arc::new(MemoryStore::new());
        let watched_repo = Arc::new(WatchedRepository::new(store, clock, 1));
        let actions = WatchingActions::new(
            watched_repo.clone(),
            Arc::new(WatchProgressClearHook::new(progress.clone())),
        );
        let token = token(&watched_repo).await;
        let e1 = video("ep1", 1, 1, "2024-01-01");
        let meta = series_meta(vec![e1.clone()]);

        // Seed real progress, then mark watched: progress cleared.
        progress
            .upsert_playback_progress(&playback_input("tt-show:1:1", 1, 500_000, 3_600_000, false), true, false)
            .await
            .expect("seed progress");
        assert!(progress.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").is_some());
        actions
            .toggle_episode_watched(&token, &meta, &e1, false, &ctx(), &|_| false)
            .await
            .expect("mark ep");
        assert!(watched_repo.is_watched("tt-show", "series", Some(1), Some(1)));
        assert!(progress.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").is_none(),
            "marking watched clears real progress");

        // Seed again, then unmark: progress cleared in this direction too.
        progress
            .upsert_playback_progress(&playback_input("tt-show:1:1", 1, 500_000, 3_600_000, false), true, false)
            .await
            .expect("seed progress 2");
        actions
            .toggle_episode_watched(&token, &meta, &e1, true, &ctx(), &|_| false)
            .await
            .expect("unmark ep");
        assert!(!watched_repo.is_watched("tt-show", "series", Some(1), Some(1)));
        assert!(progress.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").is_none(),
            "unmarking clears real progress too");
    }

    // NOT execution-compared — mirrors WatchProgressRepository.kt:1408,1482
    // + WatchingActions.kt:161: completed playback upserts cascade
    // into watched marks through WatchingActions.
    #[tokio::test]
    async fn record_playback_progress_cascades_completion_to_watched() {
        use crate::watch_progress_repository::WatchProgressClearHook;
        let progress = progress_sut();
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(NOW));
        let store: Arc<dyn ruvio_storage::KeyValueStore> = Arc::new(MemoryStore::new());
        let watched_repo = Arc::new(WatchedRepository::new(store, clock, 1));
        let actions = WatchingActions::new(
            watched_repo.clone(),
            Arc::new(WatchProgressClearHook::new(progress.clone())),
        );
        let token = token(&watched_repo).await;

        // 95% completion while not syncing remotely: stored
        // completed, cascade marks the episode watched.
        let outcome = actions
            .record_playback_progress(
                &token,
                &progress,
                &playback_input("tt-show:1:1", 1, 3_420_000, 3_600_000, false),
                true,
                false,
                None,
                &ctx(),
                &|_| false,
            )
            .await
            .expect("record");
        assert!(matches!(outcome, UpsertOutcome::Stored { cascade_to_watched: true, .. }));
        assert!(watched_repo.is_watched("tt-show", "series", Some(1), Some(1)));
        let row = progress.progress_for_video("tt-show:1:1", None, None, None).await.expect("lookup").expect("row");
        assert!(row.is_completed);
        assert_eq!(row.last_position_ms, 3_600_000);

        // Completed with no duration while syncing: progress row is
        // cleared instead of stored, watched still marked.
        let outcome = actions
            .record_playback_progress(
                &token,
                &progress,
                &playback_input("tt-show:1:2", 2, 0, 0, true),
                true,
                true,
                None,
                &ctx(),
                &|_| false,
            )
            .await
            .expect("record 2");
        assert!(matches!(outcome, UpsertOutcome::CompletedCleared { .. }));
        assert!(watched_repo.is_watched("tt-show", "series", Some(1), Some(2)));
        assert!(progress.progress_for_video("tt-show:1:2", None, None, None).await.expect("lookup").is_none());
    }

    fn cw_item() -> ContinueWatchingItem {
        ContinueWatchingItem {
            parent_meta_id: "tt1".to_string(),
            parent_meta_type: "series".to_string(),
            video_id: "tt1:1:2".to_string(),
            title: "Show".to_string(),
            background: Some("background".to_string()),
            poster: Some("poster".to_string()),
            season_number: Some(1),
            episode_number: Some(2),
            episode_title: Some("Pilot".to_string()),
            episode_thumbnail: Some("thumb".to_string()),
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors WatchingActions.kt:188,227-243;
    // ContinueWatchingMarkWatchedTest.kt:43,54,59 (design §6.2).
    #[tokio::test]
    async fn cw_mark_watched_guards() {
        let (actions, repo, hook) = sut();
        let token = token(&repo).await;
        let ctx = ctx();

        // In-progress items can be marked (episode and movie).
        assert!(can_mark_watched(&cw_item(), &ctx));
        let mut movie = cw_item();
        movie.parent_meta_type = "movie".to_string();
        movie.season_number = None;
        movie.episode_number = None;
        assert!(can_mark_watched(&movie, &ctx));

        // Aired next-up can be marked; unaired next-up cannot.
        let mut aired = cw_item();
        aired.is_next_up = true;
        aired.released = Some("2020-01-01".to_string());
        assert!(can_mark_watched(&aired, &ctx));
        let mut unaired = cw_item();
        unaired.is_next_up = true;
        unaired.released = Some("2999-01-01".to_string());
        assert!(!can_mark_watched(&unaired, &ctx));

        // Cloud library items can never be marked.
        let mut cloud = cw_item();
        cloud.parent_meta_type = "cloud".to_string();
        assert!(!can_mark_watched(&cloud, &ctx));

        // Conversion (toWatchedItem): episode becomes the watched
        // item for that episode; name/poster fallbacks match Kotlin.
        let watched = continue_watching_item_to_watched_item(&cw_item(), 5);
        assert_eq!(watched.id, "tt1");
        assert_eq!(watched.media_type, "series");
        assert_eq!(watched.name, "Pilot");
        assert_eq!(watched.poster.as_deref(), Some("thumb"));
        assert_eq!(watched.season, Some(1));
        assert_eq!(watched.episode, Some(2));
        assert_eq!(watched.video_id.as_deref(), Some("tt1:1:2"));
        assert_eq!(watched.marked_at_epoch_ms, 5);

        let mut fallbacks = cw_item();
        fallbacks.episode_title = Some("  ".to_string());
        fallbacks.episode_thumbnail = None;
        let watched = continue_watching_item_to_watched_item(&fallbacks, 0);
        assert_eq!(watched.name, "Show", "blank episode title → series title");
        assert_eq!(
            watched.poster.as_deref(),
            Some("background"),
            "no thumbnail → background"
        );

        // Action level: a guarded item marks nothing and clears
        // nothing.
        let marked = actions
            .mark_continue_watching_watched(&token, &unaired, &ctx, None, &|_| false)
            .await
            .expect("guarded mark");
        assert!(!marked);
        assert!(!repo.is_watched("tt1", "series", Some(1), Some(2)));
        assert!(hook.calls.lock().unwrap().is_empty());

        let marked = actions
            .mark_continue_watching_watched(&token, &cloud, &ctx, None, &|_| false)
            .await
            .expect("cloud mark");
        assert!(!marked);
        assert!(hook.calls.lock().unwrap().is_empty());

        // Action level: an allowed in-progress item marks watched
        // and clears its progress row.
        let marked = actions
            .mark_continue_watching_watched(&token, &cw_item(), &ctx, None, &|_| false)
            .await
            .expect("mark");
        assert!(marked);
        assert!(repo.is_watched("tt1", "series", Some(1), Some(2)));
        assert_eq!(
            hook.calls.lock().unwrap().clone(),
            vec![(vec!["tt1:1:2".to_string()], "tt1".to_string())]
        );
    }
}
