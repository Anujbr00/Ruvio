//! `ContinueWatchingPreferencesRepository` local core (Phase 3
//! step 4). Ports
//! `features/watchprogress/ContinueWatchingPreferencesRepository.kt`
//! and the `ContinueWatchingPreferencesStorage` expect/actuals:
//! the persisted CW-preferences payload (section visibility/style,
//! next-up behaviour, dismissed next-up keys, resume-prompt
//! visibility, sort/click modes) under the exact Kotlin key
//! `continue_watching_preferences_payload_<profileId>` (Q1-A: the
//! Phase-3-step-4 importer mapping uses a `""` prefix, so imported
//! payloads land on this key verbatim).
//!
//! Divergence (same family as watched/progress, Part A): Kotlin
//! decodes a corrupt payload to defaults in memory and the next
//! persist overwrites the stored value. Ruvio preserves the
//! original bytes verbatim, loads defaults, and mutating calls
//! return [`ContinueWatchingPreferencesError::PayloadUnreadable`]
//! applying nothing until a reload finds readable bytes.
//!
//! Mutation order mirrors Kotlin: update in-memory → publish
//! snapshot → persist whole payload. Mutators take the current
//! [`ProfileToken`]; stale tokens are errors.

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use ruvio_models::{
    ContinueWatchingClickAction, ContinueWatchingSectionStyle, ContinueWatchingSortMode,
    StoredContinueWatchingPreferences,
};
use ruvio_storage::{KeyValueStore, StoreError};

use crate::watched_repository::ProfileToken;

/// Errors returned by the repository's async operations.
#[derive(Debug, thiserror::Error)]
pub enum ContinueWatchingPreferencesError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("stale profile token")]
    StaleToken,
    /// Stored payload unreadable (corrupt): the edit is refused
    /// and nothing was applied or persisted. Carries the payload key.
    #[error("stored payload unreadable, edit refused: {0}")]
    PayloadUnreadable(String),
}

pub type ContinueWatchingPreferencesResult<T> =
    Result<T, ContinueWatchingPreferencesError>;

/// Importer-aligned payload key (Q1-A `""` prefix): the exact
/// Kotlin key `continue_watching_preferences_payload_<profileId>`
/// (`ContinueWatchingPreferencesStorage.android.kt:7-8` +
/// `ProfileScopedKey`).
pub fn continue_watching_preferences_payload_key(profile_id: i64) -> String {
    format!("continue_watching_preferences_payload_{profile_id}")
}

/// Published snapshot (Kotlin `ContinueWatchingPreferencesUiState`,
/// WatchProgressModels.kt:275-288) with the §4.3 defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct ContinueWatchingPreferencesSnapshot {
    pub is_visible: bool,
    pub style: ContinueWatchingSectionStyle,
    pub up_next_from_furthest_episode: bool,
    pub use_episode_thumbnails: bool,
    pub show_unaired_next_up: bool,
    pub show_premieres_in_cw: bool,
    pub blur_next_up: bool,
    pub dismissed_next_up_keys: BTreeSet<String>,
    pub show_resume_prompt_on_launch: bool,
    pub sort_mode: ContinueWatchingSortMode,
    pub click_action: ContinueWatchingClickAction,
}

impl Default for ContinueWatchingPreferencesSnapshot {
    fn default() -> Self {
        Self {
            is_visible: true,
            style: ContinueWatchingSectionStyle::default(),
            up_next_from_furthest_episode: true,
            use_episode_thumbnails: true,
            show_unaired_next_up: true,
            show_premieres_in_cw: true,
            blur_next_up: false,
            dismissed_next_up_keys: BTreeSet::new(),
            show_resume_prompt_on_launch: true,
            sort_mode: ContinueWatchingSortMode::default(),
            click_action: ContinueWatchingClickAction::default(),
        }
    }
}

/// Kotlin `normalizeDismissedNextUpKeys` (:197-200) + the
/// single-key form in `addDismissedNextUpKey` (:184): trim, cut at
/// the first `|`, drop blanks, dedup.
pub fn normalize_dismissed_next_up_keys(
    keys: impl IntoIterator<Item = String>,
) -> BTreeSet<String> {
    keys.into_iter()
        .map(|k| k.trim().split('|').next().unwrap_or_default().to_string())
        .filter(|k| !k.is_empty())
        .collect()
}

fn normalize_single_dismissed_key(key: &str) -> String {
    key.trim().split('|').next().unwrap_or_default().to_string()
}

fn snapshot_from_stored(
    stored: &StoredContinueWatchingPreferences,
) -> ContinueWatchingPreferencesSnapshot {
    ContinueWatchingPreferencesSnapshot {
        is_visible: stored.is_visible,
        style: stored.style,
        up_next_from_furthest_episode: stored.up_next_from_furthest_episode,
        use_episode_thumbnails: stored.use_episode_thumbnails,
        show_unaired_next_up: stored.show_unaired_next_up,
        show_premieres_in_cw: stored.show_premieres_in_cw,
        blur_next_up: stored.blur_next_up,
        dismissed_next_up_keys: normalize_dismissed_next_up_keys(
            stored.dismissed_next_up_keys.iter().cloned(),
        ),
        show_resume_prompt_on_launch: stored.show_resume_prompt_on_launch,
        sort_mode: stored.sort_mode,
        click_action: stored.click_action,
    }
}

fn stored_from_snapshot(
    snapshot: &ContinueWatchingPreferencesSnapshot,
) -> StoredContinueWatchingPreferences {
    StoredContinueWatchingPreferences {
        is_visible: snapshot.is_visible,
        style: snapshot.style,
        up_next_from_furthest_episode: snapshot.up_next_from_furthest_episode,
        use_episode_thumbnails: snapshot.use_episode_thumbnails,
        show_unaired_next_up: snapshot.show_unaired_next_up,
        show_premieres_in_cw: snapshot.show_premieres_in_cw,
        blur_next_up: snapshot.blur_next_up,
        dismissed_next_up_keys: snapshot.dismissed_next_up_keys.clone(),
        show_resume_prompt_on_launch: snapshot.show_resume_prompt_on_launch,
        sort_mode: snapshot.sort_mode,
        click_action: snapshot.click_action,
    }
}

struct Inner {
    profile_id: i64,
    generation: u64,
    has_loaded: bool,
    snapshot: ContinueWatchingPreferencesSnapshot,
    /// Stored payload corrupt at load (see module doc).
    payload_unreadable: bool,
}

impl Inner {
    fn new(profile_id: i64) -> Self {
        Self {
            profile_id,
            generation: 0,
            has_loaded: false,
            snapshot: ContinueWatchingPreferencesSnapshot::default(),
            payload_unreadable: false,
        }
    }
}

pub struct ContinueWatchingPreferencesRepository {
    store: Arc<dyn KeyValueStore>,
    state: RwLock<Inner>,
    persist_lock: tokio::sync::Mutex<()>,
}

impl ContinueWatchingPreferencesRepository {
    pub fn new(store: Arc<dyn KeyValueStore>, profile_id: i64) -> Self {
        Self {
            store,
            state: RwLock::new(Inner::new(profile_id)),
            persist_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn profile_id(&self) -> i64 {
        self.state.read().unwrap().profile_id
    }

    /// Current guard token; capture after `ensure_loaded`.
    pub fn token(&self) -> ProfileToken {
        let inner = self.state.read().unwrap();
        ProfileToken {
            profile_id: inner.profile_id,
            generation: inner.generation,
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.state.read().unwrap().has_loaded
    }

    /// Whether the stored payload could not be read (corrupt) at
    /// load: defaults are in memory, original bytes preserved,
    /// edits refused.
    pub fn payload_unreadable(&self) -> bool {
        self.state.read().unwrap().payload_unreadable
    }

    /// Current published snapshot. Before load: defaults.
    pub fn snapshot(&self) -> ContinueWatchingPreferencesSnapshot {
        self.state.read().unwrap().snapshot.clone()
    }

    pub async fn ensure_loaded(&self) -> ContinueWatchingPreferencesResult<()> {
        let profile_id = {
            let inner = self.state.read().unwrap();
            if inner.has_loaded {
                return Ok(());
            }
            inner.profile_id
        };
        self.load_from_disk(profile_id).await
    }

    /// Switch profiles: Kotlin `onProfileChanged` reloads
    /// unconditionally (:46-48).
    pub async fn on_profile_changed(
        &self,
        profile_id: i64,
    ) -> ContinueWatchingPreferencesResult<ProfileToken> {
        self.load_from_disk(profile_id).await?;
        Ok(self.token())
    }

    pub fn clear_local_state(&self) {
        let mut inner = self.state.write().unwrap();
        inner.has_loaded = false;
        inner.generation += 1;
        inner.snapshot = ContinueWatchingPreferencesSnapshot::default();
        inner.payload_unreadable = false;
    }

    async fn load_from_disk(
        &self,
        profile_id: i64,
    ) -> ContinueWatchingPreferencesResult<()> {
        let key = continue_watching_preferences_payload_key(profile_id);
        let mut payload_unreadable = false;
        let snapshot = match self.store.get(&key).await? {
            None => ContinueWatchingPreferencesSnapshot::default(),
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    ContinueWatchingPreferencesSnapshot::default()
                } else {
                    match serde_json::from_str::<StoredContinueWatchingPreferences>(trimmed) {
                        Ok(stored) => snapshot_from_stored(&stored),
                        Err(error) => {
                            // Kotlin decodes corrupt → defaults
                            // (:62-85); Ruvio additionally preserves
                            // the bytes and refuses edits (Part A).
                            tracing::warn!(error = %error, "corrupt CW preferences payload; starting from defaults, stored value preserved, edits refused");
                            payload_unreadable = true;
                            ContinueWatchingPreferencesSnapshot::default()
                        }
                    }
                }
            }
        };
        let mut inner = self.state.write().unwrap();
        inner.profile_id = profile_id;
        inner.generation += 1;
        inner.has_loaded = true;
        inner.snapshot = snapshot;
        inner.payload_unreadable = payload_unreadable;
        Ok(())
    }

    async fn check_token(
        &self,
        token: &ProfileToken,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.ensure_loaded().await?;
        let inner = self.state.read().unwrap();
        if token.profile_id != inner.profile_id || token.generation != inner.generation {
            return Err(ContinueWatchingPreferencesError::StaleToken);
        }
        Ok(())
    }

    fn ensure_writable(&self) -> ContinueWatchingPreferencesResult<()> {
        let inner = self.state.read().unwrap();
        if inner.payload_unreadable {
            return Err(ContinueWatchingPreferencesError::PayloadUnreadable(
                continue_watching_preferences_payload_key(inner.profile_id),
            ));
        }
        Ok(())
    }

    async fn persist(&self) -> ContinueWatchingPreferencesResult<()> {
        let _guard = self.persist_lock.lock().await;
        let (key, text) = {
            let inner = self.state.read().unwrap();
            if inner.payload_unreadable {
                // Backstop (mutators guard at entry): never
                // overwrite an unreadable stored payload.
                return Err(ContinueWatchingPreferencesError::PayloadUnreadable(
                    continue_watching_preferences_payload_key(inner.profile_id),
                ));
            }
            let stored = stored_from_snapshot(&inner.snapshot);
            (
                continue_watching_preferences_payload_key(inner.profile_id),
                serde_json::to_string(&stored).map_err(StoreError::Serde)?,
            )
        };
        self.store.put(&key, &text).await?;
        Ok(())
    }

    /// Shared setter path: token + writable guards, mutate,
    /// persist (Kotlin persists unconditionally in these setters).
    async fn mutate(
        &self,
        token: &ProfileToken,
        f: impl FnOnce(&mut ContinueWatchingPreferencesSnapshot),
    ) -> ContinueWatchingPreferencesResult<()> {
        self.check_token(token).await?;
        self.ensure_writable()?;
        {
            let mut inner = self.state.write().unwrap();
            f(&mut inner.snapshot);
        }
        self.persist().await
    }

    pub async fn set_visible(
        &self,
        token: &ProfileToken,
        is_visible: bool,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.is_visible = is_visible).await
    }

    pub async fn set_style(
        &self,
        token: &ProfileToken,
        style: ContinueWatchingSectionStyle,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.style = style).await
    }

    pub async fn set_up_next_from_furthest_episode(
        &self,
        token: &ProfileToken,
        enabled: bool,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.up_next_from_furthest_episode = enabled)
            .await
    }

    pub async fn set_use_episode_thumbnails(
        &self,
        token: &ProfileToken,
        enabled: bool,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.use_episode_thumbnails = enabled)
            .await
    }

    pub async fn set_show_unaired_next_up(
        &self,
        token: &ProfileToken,
        enabled: bool,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.show_unaired_next_up = enabled).await
    }

    pub async fn set_show_premieres_in_cw(
        &self,
        token: &ProfileToken,
        enabled: bool,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.show_premieres_in_cw = enabled).await
    }

    pub async fn set_blur_next_up(
        &self,
        token: &ProfileToken,
        enabled: bool,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.blur_next_up = enabled).await
    }

    pub async fn set_show_resume_prompt_on_launch(
        &self,
        token: &ProfileToken,
        enabled: bool,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.mutate(token, |s| s.show_resume_prompt_on_launch = enabled)
            .await
    }

    /// Kotlin skips the persist entirely when the mode is unchanged
    /// (:163-168) — nothing is written (and no writable check
    /// applies, since nothing would be edited).
    pub async fn set_sort_mode(
        &self,
        token: &ProfileToken,
        mode: ContinueWatchingSortMode,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.check_token(token).await?;
        if self.state.read().unwrap().snapshot.sort_mode == mode {
            return Ok(());
        }
        self.mutate(token, |s| s.sort_mode = mode).await
    }

    /// Kotlin skips the persist entirely when the action is
    /// unchanged (:171-176).
    pub async fn set_click_action(
        &self,
        token: &ProfileToken,
        action: ContinueWatchingClickAction,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.check_token(token).await?;
        if self.state.read().unwrap().snapshot.click_action == action {
            return Ok(());
        }
        self.mutate(token, |s| s.click_action = action).await
    }

    /// `addDismissedNextUpKey` (:138-146): normalize (trim, cut at
    /// `|`); blank or already-present keys are no-ops.
    pub async fn add_dismissed_next_up_key(
        &self,
        token: &ProfileToken,
        key: &str,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.check_token(token).await?;
        let normalized = normalize_single_dismissed_key(key);
        if normalized.is_empty() {
            return Ok(());
        }
        if self
            .state
            .read()
            .unwrap()
            .snapshot
            .dismissed_next_up_keys
            .contains(&normalized)
        {
            return Ok(());
        }
        self.mutate(token, |s| {
            s.dismissed_next_up_keys.insert(normalized);
        })
        .await
    }

    /// `removeDismissedNextUpKeysForContent` (:184-195): drop the
    /// content's own key and any `contentId|...` keys; blank id or
    /// no change → no persist.
    pub async fn remove_dismissed_next_up_keys_for_content(
        &self,
        token: &ProfileToken,
        content_id: &str,
    ) -> ContinueWatchingPreferencesResult<()> {
        self.check_token(token).await?;
        let normalized = content_id.trim();
        if normalized.is_empty() {
            return Ok(());
        }
        let prefix = format!("{normalized}|");
        let unchanged = {
            let inner = self.state.read().unwrap();
            !inner
                .snapshot
                .dismissed_next_up_keys
                .iter()
                .any(|k| k == normalized || k.starts_with(&prefix))
        };
        if unchanged {
            return Ok(());
        }
        self.mutate(token, |s| {
            s.dismissed_next_up_keys
                .retain(|k| k != normalized && !k.starts_with(&prefix));
        })
        .await
    }

    /// `applyFromSync` (:38-60): replaces the synced subset and
    /// persists; fields outside the subset are untouched.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_from_sync(
        &self,
        token: &ProfileToken,
        is_visible: bool,
        style: ContinueWatchingSectionStyle,
        up_next_from_furthest_episode: bool,
        use_episode_thumbnails: bool,
        show_unaired_next_up: bool,
        blur_next_up: bool,
        dismissed_next_up_keys: &BTreeSet<String>,
    ) -> ContinueWatchingPreferencesResult<()> {
        let normalized = normalize_dismissed_next_up_keys(dismissed_next_up_keys.iter().cloned());
        self.mutate(token, |s| {
            s.is_visible = is_visible;
            s.style = style;
            s.up_next_from_furthest_episode = up_next_from_furthest_episode;
            s.use_episode_thumbnails = use_episode_thumbnails;
            s.show_unaired_next_up = show_unaired_next_up;
            s.blur_next_up = blur_next_up;
            s.dismissed_next_up_keys = normalized;
        })
        .await
    }
}

/// Dismissed continue-watching key clearing side effect, invoked
/// from the watched repository's public mark path and the progress
/// repository's accepted series upserts (Kotlin call sites
/// `WatchedRepository.kt:777-779`, `WatchProgressRepository.kt:1459-1461`).
#[async_trait]
pub trait DismissedNextUpClearHook: Send + Sync {
    async fn remove_dismissed_next_up_keys_for_content(
        &self,
        content_id: &str,
    ) -> Result<(), ContinueWatchingPreferencesError>;
}

/// Real [`DismissedNextUpClearHook`] over
/// [`ContinueWatchingPreferencesRepository`].
pub struct ContinueWatchingPreferencesClearHook {
    repo: Arc<ContinueWatchingPreferencesRepository>,
}

impl ContinueWatchingPreferencesClearHook {
    pub fn new(repo: Arc<ContinueWatchingPreferencesRepository>) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl DismissedNextUpClearHook for ContinueWatchingPreferencesClearHook {
    async fn remove_dismissed_next_up_keys_for_content(
        &self,
        content_id: &str,
    ) -> Result<(), ContinueWatchingPreferencesError> {
        self.repo.ensure_loaded().await?;
        let token = self.repo.token();
        self.repo
            .remove_dismissed_next_up_keys_for_content(&token, content_id)
            .await
    }
}

/// Best-effort clearing for the mark/upsert side effects: failures
/// (including an unreadable CW payload) are logged and swallowed —
/// Kotlin's clearing is a fire-and-forget side effect and must
/// never fail the mark or upsert that triggered it.
pub(crate) async fn clear_dismissed_keys_best_effort(
    hook: &Arc<dyn DismissedNextUpClearHook>,
    content_ids: &[String],
) {
    for content_id in content_ids {
        if let Err(error) = hook
            .remove_dismissed_next_up_keys_for_content(content_id)
            .await
        {
            tracing::warn!(
                content_id = %content_id,
                error = %error,
                "dismissed continue-watching key clearing failed (best-effort)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch_progress_repository::{PlaybackProgressInput, WatchProgressRepository};
    use crate::watched_repository::WatchedRepository;
    use ruvio_config::{Clock, ManualClock};
    use ruvio_models::WatchedItem;
    use ruvio_storage::{KeyValueStore, MemoryStore};

    const NOW: i64 = 1_704_840_000_000;

    fn sut(profile_id: i64) -> (ContinueWatchingPreferencesRepository, Arc<MemoryStore>) {
        let store = Arc::new(MemoryStore::new());
        (
            ContinueWatchingPreferencesRepository::new(store.clone(), profile_id),
            store,
        )
    }

    async fn loaded_token(
        repo: &ContinueWatchingPreferencesRepository,
    ) -> ProfileToken {
        repo.ensure_loaded().await.expect("load");
        repo.token()
    }

    // NOT execution-compared — mirrors
    // ContinueWatchingPreferencesRepository.kt:16-31,138-146,163-195.
    #[tokio::test]
    async fn cw_preferences_defaults_and_dismissed_keys() {
        let (repo, store) = sut(1);
        let key = continue_watching_preferences_payload_key(1);

        // Absent payload → Kotlin defaults (§4.3).
        let token = loaded_token(&repo).await;
        let snap = repo.snapshot();
        assert!(snap.is_visible);
        assert_eq!(snap.style, ContinueWatchingSectionStyle::Card);
        assert!(snap.up_next_from_furthest_episode);
        assert!(snap.use_episode_thumbnails);
        assert!(snap.show_unaired_next_up);
        assert!(snap.show_premieres_in_cw);
        assert!(!snap.blur_next_up);
        assert!(snap.dismissed_next_up_keys.is_empty());
        assert!(snap.show_resume_prompt_on_launch);
        assert_eq!(snap.sort_mode, ContinueWatchingSortMode::DEFAULT);
        assert_eq!(snap.click_action, ContinueWatchingClickAction::STREAM);

        // Load normalises dismissed keys: trim, cut at `|`, drop blanks.
        store
            .put(
                &key,
                r#"{"dismissedNextUpKeys":[" tt-pro ","tt-pro|1|2","","  ","tt-other|9","tt-other"]}"#,
            )
            .await
            .expect("seed");
        repo.clear_local_state();
        let token = loaded_token(&repo).await;
        assert_eq!(
            repo.snapshot().dismissed_next_up_keys,
            BTreeSet::from(["tt-other".to_string(), "tt-pro".to_string()])
        );

        // add: normalized insert persists; blank/existing are no-ops
        // (raw bytes untouched).
        repo.add_dismissed_next_up_key(&token, " tt-new|3|4 ")
            .await
            .expect("add");
        assert!(repo.snapshot().dismissed_next_up_keys.contains("tt-new"));
        let raw_after_add = store.get(&key).await.expect("read").expect("payload");
        repo.add_dismissed_next_up_key(&token, "tt-new")
            .await
            .expect("add existing");
        repo.add_dismissed_next_up_key(&token, "   ")
            .await
            .expect("add blank");
        repo.add_dismissed_next_up_key(&token, "|9")
            .await
            .expect("add pipe-only");
        assert_eq!(
            store.get(&key).await.expect("read").expect("payload"),
            raw_after_add,
            "no-op adds must not rewrite the payload"
        );

        // remove-for-content: drops the key; repeat is a no-op.
        repo.remove_dismissed_next_up_keys_for_content(&token, " tt-pro ")
            .await
            .expect("remove");
        assert!(!repo.snapshot().dismissed_next_up_keys.contains("tt-pro"));
        let raw_after_remove = store.get(&key).await.expect("read").expect("payload");
        repo.remove_dismissed_next_up_keys_for_content(&token, "tt-pro")
            .await
            .expect("remove again");
        repo.remove_dismissed_next_up_keys_for_content(&token, "  ")
            .await
            .expect("remove blank");
        assert_eq!(
            store.get(&key).await.expect("read").expect("payload"),
            raw_after_remove,
            "unchanged removals must not rewrite the payload"
        );

        // Setters persist across a fresh repository.
        repo.set_style(&token, ContinueWatchingSectionStyle::Wide)
            .await
            .expect("set style");
        repo.set_sort_mode(&token, ContinueWatchingSortMode::SPLIT_UPCOMING)
            .await
            .expect("set sort");
        let repo2 = ContinueWatchingPreferencesRepository::new(store.clone(), 1);
        repo2.ensure_loaded().await.expect("reload");
        assert_eq!(
            repo2.snapshot().style,
            ContinueWatchingSectionStyle::Wide
        );
        assert_eq!(
            repo2.snapshot().sort_mode,
            ContinueWatchingSortMode::SPLIT_UPCOMING
        );
        assert!(repo2.snapshot().dismissed_next_up_keys.contains("tt-new"));

        // setSortMode with the current value writes nothing
        // (Kotlin :163-168): hand-ordered seed bytes survive verbatim.
        let seeded = r#"{"click_action":"STREAM","sort_mode":"DEFAULT"}"#;
        store.put(&key, seeded).await.expect("seed2");
        let repo3 = ContinueWatchingPreferencesRepository::new(store.clone(), 1);
        repo3.ensure_loaded().await.expect("load3");
        let token3 = repo3.token();
        repo3
            .set_sort_mode(&token3, ContinueWatchingSortMode::DEFAULT)
            .await
            .expect("set same sort");
        assert_eq!(
            store.get(&key).await.expect("read").expect("payload"),
            seeded,
            "unchanged setSortMode must not rewrite"
        );
    }

    // NOT execution-compared — mirrors applyFromSync subset semantics
    // (ContinueWatchingPreferencesRepository.kt:38-60).
    #[tokio::test]
    async fn cw_preferences_apply_from_sync_subset() {
        let (repo, store) = sut(1);
        let key = continue_watching_preferences_payload_key(1);
        store
            .put(
                &key,
                r#"{"showPremieresInCw":false,"sort_mode":"STREAMING_STYLE","showResumePromptOnLaunch":false,"click_action":"DETAILS","isVisible":true}"#,
            )
            .await
            .expect("seed");
        let token = loaded_token(&repo).await;
        repo.apply_from_sync(
            &token,
            false,
            ContinueWatchingSectionStyle::Poster,
            false,
            false,
            false,
            true,
            &BTreeSet::from([" tt-sync|1 ".to_string()]),
        )
        .await
        .expect("apply");
        let snap = repo.snapshot();
        assert!(!snap.is_visible);
        assert_eq!(snap.style, ContinueWatchingSectionStyle::Poster);
        assert!(!snap.up_next_from_furthest_episode);
        assert!(!snap.use_episode_thumbnails);
        assert!(!snap.show_unaired_next_up);
        assert!(snap.blur_next_up);
        assert_eq!(
            snap.dismissed_next_up_keys,
            BTreeSet::from(["tt-sync".to_string()])
        );
        // Untouched fields survive.
        assert!(!snap.show_premieres_in_cw);
        assert_eq!(snap.sort_mode, ContinueWatchingSortMode::STREAMING_STYLE);
        assert!(!snap.show_resume_prompt_on_launch);
        assert_eq!(snap.click_action, ContinueWatchingClickAction::DETAILS);
    }

    // NOT execution-compared — Part A rule applied to this store:
    // corrupt payload → defaults, bytes preserved, edits error.
    #[tokio::test]
    async fn cw_preferences_corrupt_payload_preserved_and_edits_error() {
        let (repo, store) = sut(1);
        let key = continue_watching_preferences_payload_key(1);
        store.put(&key, "{not json").await.expect("seed");
        repo.ensure_loaded().await.expect("load");
        assert!(repo.payload_unreadable());
        assert_eq!(
            repo.snapshot(),
            ContinueWatchingPreferencesSnapshot::default()
        );

        let token = repo.token();
        let err = repo
            .set_style(&token, ContinueWatchingSectionStyle::Wide)
            .await
            .expect_err("edit while unreadable must error");
        assert!(
            matches!(
                err,
                ContinueWatchingPreferencesError::PayloadUnreadable(_)
            ),
            "{err:?}"
        );
        assert!(repo
            .add_dismissed_next_up_key(&token, "tt-x")
            .await
            .is_err());
        assert_eq!(
            store.get(&key).await.expect("read"),
            Some("{not json".to_string()),
            "corrupt original preserved verbatim"
        );

        // Repair + reload clears the block.
        store.put(&key, r#"{"style":"Poster"}"#).await.expect("repair");
        repo.clear_local_state();
        repo.ensure_loaded().await.expect("reload");
        assert!(!repo.payload_unreadable());
        let token = repo.token();
        repo.set_style(&token, ContinueWatchingSectionStyle::Wide)
            .await
            .expect("edit after repair");
        assert_eq!(
            repo.snapshot().style,
            ContinueWatchingSectionStyle::Wide
        );
    }

    // NOT execution-compared — mirrors WatchedRepository.kt:777-779
    // (public mark), WatchProgressRepository.kt:1459-1461 (series
    // upsert), ContinueWatchingPreferencesRepository.kt:184.
    #[tokio::test]
    async fn cw_dismissed_cleared_on_mark_and_completion() {
        let store = Arc::new(MemoryStore::new());
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(NOW));
        let cw = Arc::new(ContinueWatchingPreferencesRepository::new(
            store.clone(),
            1,
        ));
        cw.ensure_loaded().await.expect("cw load");
        let cw_token = cw.token();
        for id in ["tt-show", "tt-other", "tt-third"] {
            cw.add_dismissed_next_up_key(&cw_token, id)
                .await
                .expect("seed dismissed");
        }
        let hook: Arc<dyn DismissedNextUpClearHook> =
            Arc::new(ContinueWatchingPreferencesClearHook::new(cw.clone()));
        let watched = WatchedRepository::new(store.clone(), clock.clone(), 1)
            .with_dismissed_clear_hook(hook.clone());
        let progress = WatchProgressRepository::new(store.clone(), clock, 1)
            .with_dismissed_clear_hook(hook);

        watched.ensure_loaded().await.expect("watched load");
        let w_token = watched.token();
        progress.ensure_loaded().await.expect("progress load");

        let episode_item = |id: &str| WatchedItem {
            id: id.to_string(),
            media_type: "series".to_string(),
            season: Some(1),
            episode: Some(2),
            ..Default::default()
        };

        // Public mark of an episode clears that content's key only.
        watched
            .mark_watched(&w_token, &[episode_item("tt-show")])
            .await
            .expect("mark");
        let dismissed = cw.snapshot().dismissed_next_up_keys;
        assert!(!dismissed.contains("tt-show"), "mark clears dismissed");
        assert!(dismissed.contains("tt-other"));

        // The playback-completion internal path does NOT clear
        // (Kotlin clears only in the public markWatched overload).
        watched
            .mark_watched_from_playback_completion(&w_token, &episode_item("tt-third"), true)
            .await
            .expect("completion mark");
        assert!(
            cw.snapshot().dismissed_next_up_keys.contains("tt-third"),
            "completion mark path must not clear"
        );

        // An accepted series upsert clears the content's key
        // (the completion side of the registry row).
        progress
            .upsert_playback_progress(
                &PlaybackProgressInput {
                    target_profile_id: 1,
                    content_type: "series".to_string(),
                    parent_meta_id: "tt-other".to_string(),
                    parent_meta_type: "series".to_string(),
                    video_id: "tt-other:1:1".to_string(),
                    title: "Other".to_string(),
                    season_number: Some(1),
                    episode_number: Some(1),
                    position_ms: 3_600_000,
                    duration_ms: 3_600_000,
                    ..Default::default()
                },
                true,
                false,
            )
            .await
            .expect("series upsert");
        assert!(
            !cw.snapshot().dismissed_next_up_keys.contains("tt-other"),
            "series upsert clears dismissed"
        );
        assert!(cw.snapshot().dismissed_next_up_keys.contains("tt-third"));
    }
}
