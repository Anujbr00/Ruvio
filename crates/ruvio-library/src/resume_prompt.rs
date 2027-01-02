//! `ResumePromptRepository` (Phase 3 step 4). Ports
//! `features/watchprogress/ResumePromptRepository.kt` and the
//! `ResumePromptStorage` expect/actuals: on player entry the app
//! records `was_in_player` + the last video id; on launch,
//! `consumeResumePrompt` clears both flags first, then resolves
//! the resumable row (or the next released episode) for the
//! resume prompt.
//!
//! Keys are the exact Android/importer keys (Q1-A `""` prefix):
//! `was_in_player_<profileId>` (stored as `"true"`/`"false"` text,
//! the importer's JSON-text form for the legacy boolean) and
//! `last_player_video_id_<profileId>` (`ResumePromptStorage.android.kt`).
//! (The iOS actual uses `nuvio_resume_prompt_*`-prefixed
//! UserDefaults keys; that surface arrives with the iOS FFI
//! bridge, like other stores.)
//!
//! Shell-side inputs stay shell-side (WatchingActions precedent):
//! the fetched meta is passed in (`None` = fetch failed), and the
//! shuffle branch — `EpisodeShuffleRepository` is not ported yet —
//! arrives as a [`NextEpisodeHint`] from the caller.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use ruvio_models::{ContinueWatchingItem, MetaDetails, MetaVideo};
use ruvio_storage::{KeyValueStore, StoreError};

use crate::continue_watching::{
    next_released_episode_after_meta, to_continue_watching_item,
    to_up_next_continue_watching_item,
};
use crate::release_dates::ReleaseContext;
use crate::watch_progress_repository::{ProgressError, WatchProgressRepository};

/// Errors returned by the repository's async operations.
#[derive(Debug, thiserror::Error)]
pub enum ResumePromptError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Progress(#[from] ProgressError),
}

pub type ResumePromptResult<T> = Result<T, ResumePromptError>;

/// Importer-aligned storage keys (Q1-A `""` prefix).
pub fn was_in_player_key(profile_id: i64) -> String {
    format!("was_in_player_{profile_id}")
}

/// Importer-aligned storage key (Q1-A `""` prefix).
pub fn last_player_video_id_key(profile_id: i64) -> String {
    format!("last_player_video_id_{profile_id}")
}

/// How the next-episode leg of `consumeResumePrompt` resolves
/// (Kotlin's shuffle-enabled branch vs `nextReleasedEpisodeAfter`).
pub enum NextEpisodeHint<'a> {
    /// Shuffle settings disabled/absent: compute the next released
    /// episode from the fetched meta (Kotlin else-branch).
    ReleasedNext,
    /// Shuffle enabled and `select` returned this episode.
    ShufflePicked(&'a MetaVideo),
    /// Shuffle enabled but `select` found nothing: Kotlin returns
    /// null (no released-next fallback).
    ShuffleUnavailable,
}

pub struct ResumePromptRepository {
    store: Arc<dyn KeyValueStore>,
    profile_id: AtomicI64,
}

impl ResumePromptRepository {
    pub fn new(store: Arc<dyn KeyValueStore>, profile_id: i64) -> Self {
        Self {
            store,
            profile_id: AtomicI64::new(profile_id),
        }
    }

    pub fn profile_id(&self) -> i64 {
        self.profile_id.load(Ordering::Relaxed)
    }

    /// Point the repository at another profile (Kotlin reads the
    /// active profile at call time; Rust repositories are
    /// per-profile, so the composition root switches explicitly).
    pub fn set_profile_id(&self, profile_id: i64) {
        self.profile_id.store(profile_id, Ordering::Relaxed);
    }

    /// `markPlayerEntered` (ResumePromptRepository.kt:14-17).
    pub async fn mark_player_entered(&self, video_id: &str) -> ResumePromptResult<()> {
        let profile_id = self.profile_id();
        self.store
            .put(&was_in_player_key(profile_id), "true")
            .await?;
        self.store
            .put(&last_player_video_id_key(profile_id), video_id)
            .await?;
        Ok(())
    }

    /// `markPlayerExitedNormally` (:19-22).
    pub async fn mark_player_exited_normally(&self) -> ResumePromptResult<()> {
        let profile_id = self.profile_id();
        self.store
            .put(&was_in_player_key(profile_id), "false")
            .await?;
        self.store.remove(&last_player_video_id_key(profile_id)).await?;
        Ok(())
    }

    pub async fn was_in_player(&self) -> ResumePromptResult<bool> {
        let profile_id = self.profile_id();
        Ok(matches!(
            self.store.get(&was_in_player_key(profile_id)).await?.as_deref(),
            Some(text) if text.trim() == "true"
        ))
    }

    pub async fn last_player_video_id(&self) -> ResumePromptResult<Option<String>> {
        let profile_id = self.profile_id();
        Ok(self
            .store
            .get(&last_player_video_id_key(profile_id))
            .await?)
    }

    /// `consumeResumePrompt` (:24-63): when `was_in_player` is
    /// false, returns None leaving the flags untouched; otherwise
    /// both flags are cleared first, then the video's progress row
    /// resolves to a resume item (resumable), a next-up item
    /// (completed episode), or None.
    pub async fn consume_resume_prompt(
        &self,
        progress: &WatchProgressRepository,
        meta: Option<&MetaDetails>,
        next: NextEpisodeHint<'_>,
        ctx: &ReleaseContext<'_>,
    ) -> ResumePromptResult<Option<ContinueWatchingItem>> {
        if !self.was_in_player().await? {
            return Ok(None);
        }
        let video_id = self.last_player_video_id().await?;
        self.mark_player_exited_normally().await?;

        let Some(video_id) = video_id else {
            return Ok(None);
        };
        if video_id.trim().is_empty() {
            return Ok(None);
        }

        let Some(entry) = progress
            .progress_for_video(&video_id, None, None, None)
            .await?
        else {
            return Ok(None);
        };

        if entry.is_resumable() {
            return Ok(Some(to_continue_watching_item(&entry)));
        }
        if !entry.is_episode() {
            return Ok(None);
        }
        let Some(meta) = meta else {
            return Ok(None);
        };

        let (next_episode, is_shuffle) = match next {
            NextEpisodeHint::ShufflePicked(pick) => (Some(pick.clone()), true),
            NextEpisodeHint::ShuffleUnavailable => (None, true),
            NextEpisodeHint::ReleasedNext => (
                next_released_episode_after_meta(
                    meta,
                    entry.season_number,
                    entry.episode_number,
                    false,
                    ctx,
                ),
                false,
            ),
        };
        let Some(next_episode) = next_episode else {
            return Ok(None);
        };

        let mut item = to_up_next_continue_watching_item(&entry, &next_episode, ctx);
        if is_shuffle {
            item.shuffle_playback = true;
            item.is_release_alert = false;
            item.is_new_season_release = false;
        }
        Ok(Some(item))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch_progress_repository::PlaybackProgressInput;
    use ruvio_config::{Clock, ManualClock};
    use ruvio_storage::{KeyValueStore, MemoryStore};

    const NOW: i64 = 1_781_481_600_000; // 2026-06-15T00:00:00Z

    fn sut() -> (
        ResumePromptRepository,
        WatchProgressRepository,
        Arc<MemoryStore>,
    ) {
        let store = Arc::new(MemoryStore::new());
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(NOW));
        let progress =
            WatchProgressRepository::new(store.clone(), clock, 1);
        (
            ResumePromptRepository::new(store.clone(), 1),
            progress,
            store,
        )
    }

    fn ctx() -> ReleaseContext<'static> {
        ReleaseContext::utc("2026-06-15", NOW)
    }

    fn input(
        parent_meta_type: &str,
        parent_meta_id: &str,
        video_id: &str,
        season: Option<i64>,
        episode: Option<i64>,
        position_ms: i64,
        duration_ms: i64,
    ) -> PlaybackProgressInput {
        PlaybackProgressInput {
            target_profile_id: 1,
            content_type: parent_meta_type.to_string(),
            parent_meta_id: parent_meta_id.to_string(),
            parent_meta_type: parent_meta_type.to_string(),
            video_id: video_id.to_string(),
            title: "Show".to_string(),
            season_number: season,
            episode_number: episode,
            position_ms,
            duration_ms,
            ..Default::default()
        }
    }

    fn meta_with_next() -> MetaDetails {
        let ep = |id: &str, s: i64, e: i64, released: &str| MetaVideo {
            id: id.to_string(),
            title: Some(format!("Ep {e}")),
            released: Some(released.to_string()),
            season: Some(s),
            episode: Some(e),
            ..Default::default()
        };
        MetaDetails {
            id: "tt1".to_string(),
            media_type: "series".to_string(),
            videos: vec![
                ep("tt1:1:1", 1, 1, "2026-06-01"),
                ep("tt1:1:2", 1, 2, "2026-06-08"),
                ep("tt1:1:3", 1, 3, "2026-06-14"),
            ],
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors ResumePromptRepository.kt:14,19,24.
    #[tokio::test]
    async fn resume_prompt_lifecycle() {
        let (repo, progress, store) = sut();

        // Entered sets both flags; exited-normally clears them.
        repo.mark_player_entered("tt1:1:2").await.expect("entered");
        assert!(repo.was_in_player().await.expect("was"));
        assert_eq!(
            repo.last_player_video_id().await.expect("last").as_deref(),
            Some("tt1:1:2")
        );
        repo.mark_player_exited_normally()
            .await
            .expect("exited");
        assert!(!repo.was_in_player().await.expect("was"));
        assert_eq!(repo.last_player_video_id().await.expect("last"), None);

        // Consume with was_in_player=false → None, flags untouched
        // (even a stale last id survives: Kotlin early-returns).
        store
            .put(&last_player_video_id_key(1), "tt-stale")
            .await
            .expect("seed stale");
        assert!(repo
            .consume_resume_prompt(&progress, None, NextEpisodeHint::ReleasedNext, &ctx())
            .await
            .expect("consume")
            .is_none());
        assert_eq!(
            repo.last_player_video_id().await.expect("last").as_deref(),
            Some("tt-stale"),
            "flags untouched when not consumed"
        );

        // Blank video id: consumed (flags cleared) → None.
        repo.mark_player_entered("  ").await.expect("entered blank");
        assert!(repo
            .consume_resume_prompt(&progress, None, NextEpisodeHint::ReleasedNext, &ctx())
            .await
            .expect("consume")
            .is_none());
        assert!(!repo.was_in_player().await.expect("was"));
        assert_eq!(repo.last_player_video_id().await.expect("last"), None);

        // Resumable entry → resume item; flags cleared.
        progress
            .upsert_playback_progress(
                &input("movie", "tt-movie", "tt-movie", None, None, 600_000, 3_600_000),
                true,
                false,
            )
            .await
            .expect("seed progress");
        repo.mark_player_entered("tt-movie").await.expect("entered");
        let item = repo
            .consume_resume_prompt(&progress, None, NextEpisodeHint::ReleasedNext, &ctx())
            .await
            .expect("consume")
            .expect("resume item");
        assert!(!item.is_next_up);
        assert_eq!(item.video_id, "tt-movie");
        assert_eq!(item.resume_position_ms, 600_000);
        assert!(!repo.was_in_player().await.expect("was"));

        // Completed episode → next-up item from the fetched meta.
        progress
            .upsert_playback_progress(
                &input("series", "tt1", "tt1:1:2", Some(1), Some(2), 3_600_000, 3_600_000),
                true,
                false,
            )
            .await
            .expect("seed completed");
        let meta = meta_with_next();
        repo.mark_player_entered("tt1:1:2").await.expect("entered");
        let item = repo
            .consume_resume_prompt(
                &progress,
                Some(&meta),
                NextEpisodeHint::ReleasedNext,
                &ctx(),
            )
            .await
            .expect("consume")
            .expect("next-up item");
        assert!(item.is_next_up);
        assert_eq!(item.video_id, "tt1:1:3");
        assert_eq!(item.next_up_seed_season_number, Some(1));
        assert_eq!(item.next_up_seed_episode_number, Some(2));
        assert!(!item.shuffle_playback);

        // Completed episode without meta (fetch failed) → None.
        repo.mark_player_entered("tt1:1:2").await.expect("entered");
        assert!(repo
            .consume_resume_prompt(&progress, None, NextEpisodeHint::ReleasedNext, &ctx())
            .await
            .expect("consume")
            .is_none());

        // Completed non-episode → None.
        progress
            .upsert_playback_progress(
                &input("movie", "tt-done", "tt-done", None, None, 3_600_000, 3_600_000),
                true,
                false,
            )
            .await
            .expect("seed completed movie");
        repo.mark_player_entered("tt-done").await.expect("entered");
        assert!(repo
            .consume_resume_prompt(&progress, Some(&meta), NextEpisodeHint::ReleasedNext, &ctx())
            .await
            .expect("consume")
            .is_none());

        // Shuffle pick wins and marks the item (alerts cleared even
        // though a recent S2 release would otherwise alert).
        let shuffle_ep = MetaVideo {
            id: "tt1:2:1".to_string(),
            title: Some("Shuffle ep".to_string()),
            released: Some("2026-06-14".to_string()),
            season: Some(2),
            episode: Some(1),
            ..Default::default()
        };
        repo.mark_player_entered("tt1:1:2").await.expect("entered");
        let item = repo
            .consume_resume_prompt(
                &progress,
                Some(&meta),
                NextEpisodeHint::ShufflePicked(&shuffle_ep),
                &ctx(),
            )
            .await
            .expect("consume")
            .expect("shuffle item");
        assert!(item.shuffle_playback);
        assert!(!item.is_release_alert);
        assert!(!item.is_new_season_release);
        assert_eq!(item.video_id, "tt1:2:1");

        // Shuffle enabled but nothing picked → None (no fallback).
        repo.mark_player_entered("tt1:1:2").await.expect("entered");
        assert!(repo
            .consume_resume_prompt(
                &progress,
                Some(&meta),
                NextEpisodeHint::ShuffleUnavailable,
                &ctx(),
            )
            .await
            .expect("consume")
            .is_none());
    }
}
