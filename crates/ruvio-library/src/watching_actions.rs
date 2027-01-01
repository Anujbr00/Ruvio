//! `WatchingActions` watched-side orchestration. Ports the watched
//! half of `features/watching/application/WatchingActions.kt`:
//! poster/episode/season toggles (with progress clearing in both
//! directions), series reconciliation, and the playback-completion
//! cascade into watched marks.
//!
//! The progress repository lands in step 3; until then the clearing
//! side effect goes through [`ProgressClearHook`] (the production
//! wiring passes the real repository, tests a recording fake).
//! Meta fetching stays shell-side: callers pass the fetched
//! `MetaDetails` (or `None` when the fetch failed), exactly the
//! branch points Kotlin's `MetaDetailsRepository.fetch` produces.

use std::sync::Arc;

use async_trait::async_trait;
use ruvio_models::{MetaDetails, MetaPreview, MetaVideo, WatchProgressEntry};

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

/// Progress-clearing side effect of watched toggles (step 3 wires
/// the real `WatchProgressRepository`; see module doc).
#[async_trait]
pub trait ProgressClearHook: Send + Sync {
    async fn clear_progress(
        &self,
        video_ids: &[String],
        parent_meta_id: &str,
    ) -> Result<(), WatchedError>;
}

/// No-op hook (pre-step-3 wiring and tests that don't assert clears).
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
}
