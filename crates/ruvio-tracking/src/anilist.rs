//! AniList client (anime adaptation of Mihon's
//! `data/track/anilist`: GraphQL search, find-in-list, upsert via
//! `SaveMediaListEntry`, implicit-token auth). Wire layer only;
//! the bind/update decision rules live in `super` (`decide_anime_update`,
//! `pick_anime_candidate`) mirroring Mihon `bind()`/`update()`.
//!
//! Auth is the AniList implicit flow (`response_type=token`): the
//! shell opens `auth_url()`, captures the access token from the
//! redirect fragment, and hands it to `login_with_token`, which
//! validates it via the Viewer query. Tokens are bearer-only (no
//! refresh in this flow; expiry surfaced as a401 → re-login, like
//! Mihon). Errors never echo bodies, tokens, or GraphQL messages.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Mutex;

use ruvio_models::*;

use super::{
    anime_content_key, decide_anime_update, pick_anime_candidate, target_anime_progress,
    TrackTarget, TrackerBindings, TrackingProviderApi, TrackingSnapshot, ANILIST_PROVIDER_ID,
    AnimeListStatus, AnimeMediaRef, RemoteListEntry,
};

pub const ANILIST_BASE_URL: &str = "https://graphql.anilist.co";
pub const ANILIST_AUTHORIZE_URL: &str = "https://anilist.co/api/v2/oauth/authorize";

#[derive(Debug, Clone, PartialEq)]
pub struct AnilistConfig {
    /// Registered AniList API client id (the app's own — not
    /// borrowed from other clients).
    pub client_id: String,
    pub base_url: String,
}

impl AnilistConfig {
    pub fn new(client_id: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            base_url: ANILIST_BASE_URL.to_string(),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

pub struct AnilistClient {
    config: AnilistConfig,
    token: Option<String>,
    user_id: Mutex<Option<i64>>,
    bindings: Option<TrackerBindings>,
    client: reqwest::Client,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct AniListTitles {
    #[serde(default)]
    romaji: Option<String>,
    #[serde(default)]
    english: Option<String>,
    #[serde(default)]
    native: Option<String>,
    #[serde(default, rename = "userPreferred")]
    user_preferred: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct AniListMedia {
    id: i64,
    #[serde(default)]
    title: AniListTitles,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    episodes: Option<i64>,
    #[serde(default, rename = "seasonYear")]
    season_year: Option<i64>,
    #[serde(default)]
    popularity: Option<i64>,
}

impl AniListMedia {
    fn to_ref(&self) -> AnimeMediaRef {
        AnimeMediaRef {
            provider_media_id: self.id,
            titles: [
                self.title.user_preferred.as_deref(),
                self.title.english.as_deref(),
                self.title.romaji.as_deref(),
                self.title.native.as_deref(),
            ]
            .into_iter()
            .flatten()
            .map(|s| s.to_string())
            .collect(),
            format: self.format.clone(),
            year: self.season_year,
            episodes: self.episodes,
            popularity: self.popularity.unwrap_or(0),
        }
    }

    fn display_title(&self) -> String {
        self.title
            .user_preferred
            .clone()
            .or_else(|| self.title.english.clone())
            .or_else(|| self.title.romaji.clone())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct AniListEntry {
    id: i64,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    progress: Option<i64>,
    #[serde(default)]
    media: Option<AniListMedia>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AniListViewer {
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

fn api_status(status: AnimeListStatus) -> &'static str {
    match status {
        AnimeListStatus::Watching => "CURRENT",
        AnimeListStatus::Completed => "COMPLETED",
        AnimeListStatus::Paused => "PAUSED",
        AnimeListStatus::Dropped => "DROPPED",
        AnimeListStatus::Planning => "PLANNING",
        AnimeListStatus::Repeating => "REPEATING",
    }
}

fn from_api_status(status: &str) -> AnimeListStatus {
    match status {
        "COMPLETED" => AnimeListStatus::Completed,
        "PAUSED" => AnimeListStatus::Paused,
        "DROPPED" => AnimeListStatus::Dropped,
        "PLANNING" => AnimeListStatus::Planning,
        "REPEATING" => AnimeListStatus::Repeating,
        _ => AnimeListStatus::Watching,
    }
}

impl AnilistClient {
    pub fn new(config: AnilistConfig) -> Self {
        Self {
            config,
            token: None,
            user_id: Mutex::new(None),
            bindings: None,
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    pub fn with_token(config: AnilistConfig, token: impl Into<String>) -> Self {
        let mut client = Self::new(config);
        client.token = Some(token.into());
        client
    }

    pub fn set_token(&mut self, token: impl Into<String>) {
        self.token = Some(token.into());
        *self.user_id.lock().expect("user_id lock") = None;
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Attach the bindings store used by the `TrackingProviderApi`
    /// surface (inherent `sync_target`/`sync_status` take bindings
    /// explicitly; the trait has no such parameter).
    pub fn with_bindings(mut self, bindings: TrackerBindings) -> Self {
        self.bindings = Some(bindings);
        self
    }

    fn require_bindings(&self) -> Result<&TrackerBindings> {
        self.bindings
            .as_ref()
            .ok_or_else(|| anyhow!("anilist client has no tracker bindings configured"))
    }

    /// Implicit-flow authorize URL (Mihon `AnilistApi.authUrl`).
    pub fn auth_url(&self) -> String {
        format!(
            "{ANILIST_AUTHORIZE_URL}?client_id={}&response_type=token",
            self.config.client_id
        )
    }

    /// Validate a freshly captured token (Viewer query) and cache
    /// the numeric user id the list queries need.
    pub async fn login_with_token(&mut self, token: impl Into<String>) -> Result<AniListViewer> {
        self.set_token(token);
        let viewer = self.viewer().await?;
        *self.user_id.lock().expect("user_id lock") = Some(viewer.id);
        Ok(viewer)
    }

    pub async fn viewer(&self) -> Result<AniListViewer> {
        let data = self.graphql("viewer", "query { Viewer { id name } }", json!({})).await?;
        let viewer: AniListViewer = serde_json::from_value(data["Viewer"].clone())
            .map_err(|_| anyhow!("anilist viewer: malformed response"))?;
        Ok(viewer)
    }

    async fn resolve_user_id(&self) -> Result<i64> {
        if let Some(id) = *self.user_id.lock().expect("user_id lock") {
            return Ok(id);
        }
        let viewer = self.viewer().await?;
        *self.user_id.lock().expect("user_id lock") = Some(viewer.id);
        Ok(viewer.id)
    }

    async fn graphql(&self, op: &str, query: &str, variables: Value) -> Result<Value> {
        let token = self
            .token
            .as_deref()
            .ok_or_else(|| anyhow!("anilist not connected"))?;
        let resp = self
            .client
            .post(&self.config.base_url)
            .bearer_auth(token)
            .json(&json!({ "query": query, "variables": variables }))
            .send()
            .await
            .map_err(|_| anyhow!("anilist {op} request failed"))?;
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            bail!("anilist {op} failed: HTTP {status} (token expired or invalid)");
        }
        if status == 429 {
            bail!("anilist {op} failed: HTTP 429 (rate limited)");
        }
        if !(200..300).contains(&status) {
            bail!("anilist {op} failed: HTTP {status}");
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| anyhow!("anilist {op}: malformed response"))?;
        if body.get("errors").and_then(|e| e.as_array()).is_some_and(|a| !a.is_empty()) {
            bail!("anilist {op} failed: GraphQL error");
        }
        Ok(body.get("data").cloned().unwrap_or(Value::Null))
    }

    pub async fn search(&self, query: &str) -> Result<Vec<AniListMedia>> {
        let data = self
            .graphql(
                "search",
                "query ($search: String) { Page(perPage: 10) { media(search: $search, type: ANIME, sort: SEARCH_MATCH) { id title { romaji english native userPreferred } format episodes seasonYear popularity } } }",
                json!({ "search": query }),
            )
            .await?;
        let media = data["Page"]["media"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::new();
        for raw in media {
            if let Ok(m) = serde_json::from_value::<AniListMedia>(raw) {
                out.push(m);
            }
        }
        Ok(out)
    }

    pub async fn media_by_id(&self, id: i64) -> Result<Option<AniListMedia>> {
        let data = self
            .graphql(
                "details",
                "query ($id: Int) { Media(id: $id, type: ANIME) { id title { romaji english native userPreferred } format episodes seasonYear popularity } }",
                json!({ "id": id }),
            )
            .await?;
        if data["Media"].is_null() {
            return Ok(None);
        }
        Ok(serde_json::from_value(data["Media"].clone()).ok())
    }

    pub async fn find_list_entry(&self, user_id: i64, media_id: i64) -> Result<Option<RemoteListEntry>> {
        let data = self
            .graphql(
                "find entry",
                "query ($userId: Int, $mediaId: Int) { Page { mediaList(userId: $userId, mediaId: $mediaId) { id status progress media { id episodes } } } }",
                json!({ "userId": user_id, "mediaId": media_id }),
            )
            .await?;
        let entries = data["Page"]["mediaList"].as_array().cloned().unwrap_or_default();
        let Some(entry) = entries.first() else {
            return Ok(None);
        };
        let parsed: AniListEntry = serde_json::from_value(entry.clone())
            .map_err(|_| anyhow!("anilist find entry: malformed response"))?;
        Ok(Some(entry_to_remote(parsed)))
    }

    async fn save_entry(
        &self,
        media_id: i64,
        list_id: Option<i64>,
        status: AnimeListStatus,
        progress: i64,
        started_today: bool,
        completed_today: bool,
    ) -> Result<RemoteListEntry> {
        let today = chrono::Local::now()
            .format("%Y-%m-%d")
            .to_string();
        let (year, month, day) = parse_ymd(&today);
        let fuzzy = |include: bool, value: &Value| -> Value {
            if include {
                value.clone()
            } else {
                Value::Null
            }
        };
        let started = json!({ "year": year, "month": month, "day": day });
        let data = self
            .graphql(
                "save entry",
                "mutation ($mediaId: Int, $listId: Int, $progress: Int, $status: MediaListStatus, $startedAt: FuzzyDateInt, $completedAt: FuzzyDateInt) { SaveMediaListEntry(mediaId: $mediaId, id: $listId, progress: $progress, status: $status, startedAt: $startedAt, completedAt: $completedAt) { id status progress media { id episodes } } }",
                json!({
                    "mediaId": media_id,
                    "listId": list_id,
                    "progress": progress,
                    "status": api_status(status),
                    "startedAt": fuzzy(started_today, &started),
                    "completedAt": fuzzy(completed_today, &started),
                }),
            )
            .await?;
        let parsed: AniListEntry = serde_json::from_value(data["SaveMediaListEntry"].clone())
            .map_err(|_| anyhow!("anilist save entry: malformed response"))?;
        Ok(entry_to_remote_keep_status(parsed, status, progress))
    }

    async fn delete_entry_by_list_id(&self, list_id: i64) -> Result<()> {
        self.graphql(
            "delete entry",
            "mutation ($id: Int) { DeleteMediaListEntry(id: $id) { deleted } }",
            json!({ "id": list_id }),
        )
        .await?;
        Ok(())
    }

    /// Resolve (media, remote entry) for a target, searching and
    /// scoring when unbound (Mihon bind path). Returns the media
    /// id, its total episodes when known, and the remote entry.
    async fn resolve(
        &self,
        bindings: &TrackerBindings,
        content_key: &str,
        target: &TrackTarget,
    ) -> Result<(i64, Option<i64>, Option<RemoteListEntry>, bool)> {
        let binding = bindings.get(content_key).await?;
        let user_id = self.resolve_user_id().await?;

        let media_id = match binding.as_ref().and_then(|b| b.anilist_media_id) {
            Some(id) => id,
            None => {
                let results = self.search(&target.title).await?;
                let refs: Vec<AnimeMediaRef> = results.iter().map(|m| m.to_ref()).collect();
                let is_movie = target.episode.is_none()
                    && target.season.is_none()
                    && matches!(target.media_type.as_str(), "movie" | "MOVIE");
                let picked = pick_anime_candidate(&refs, &target.title, target.year, is_movie)
                    .ok_or_else(|| anyhow!("anilist: no confident match"))?;
                picked.provider_media_id
            }
        };

        let media = self.media_by_id(media_id).await?;
        let total = media.as_ref().and_then(|m| m.episodes);
        let listed = binding.as_ref().and_then(|b| b.anilist_list_id);
        let _ = listed; // list id is re-derived by find_list_entry below
        let remote = self.find_list_entry(user_id, media_id).await?;
        Ok((media_id, total.or_else(|| remote.as_ref().and_then(|r| r.total)), remote, binding.is_some()))
    }

    /// Scrobble one target (Mihon bind+update): auto-adds the anime
    /// to the AniList list when unbound/unlisted, applies the
    /// completion/no-regression rules, persists the binding.
    /// Returns the remote entry after sync (or the pre-existing
    /// entry when the update is a no-op).
    pub async fn sync_target(
        &self,
        bindings: &TrackerBindings,
        content_key: &str,
        target: &TrackTarget,
        episode_completed: bool,
    ) -> Result<RemoteListEntry> {
        let (media_id, total, remote, _bound) = self.resolve(bindings, content_key, target).await?;
        let target_progress = target_anime_progress(target, episode_completed);
        let Some((status, progress)) = decide_anime_update(remote.as_ref(), target_progress, total) else {
            return Ok(remote.expect("no-op implies an existing remote entry"));
        };
        let started_today = remote.is_none();
        let completed_today = status == AnimeListStatus::Completed
            && remote.as_ref().map(|r| r.status) != Some(AnimeListStatus::Completed);
        let saved = self
            .save_entry(
                media_id,
                remote.as_ref().and_then(|r| r.list_id),
                status,
                progress,
                started_today,
                completed_today,
            )
            .await?;
        let mut binding = bindings.get(content_key).await?.unwrap_or_default();
        binding.anilist_media_id = Some(media_id);
        binding.anilist_list_id = saved.list_id;
        bindings.put(content_key, &binding).await?;
        Ok(saved)
    }

    /// Set an explicit list status (progress never regresses except
    /// an explicit Completed, which jumps to the total when known).
    pub async fn sync_status(
        &self,
        bindings: &TrackerBindings,
        content_key: &str,
        target: &TrackTarget,
        status: AnimeListStatus,
    ) -> Result<RemoteListEntry> {
        let (media_id, total, remote, _bound) = self.resolve(bindings, content_key, target).await?;
        let remote_progress = remote.as_ref().map(|r| r.progress).unwrap_or(0);
        let progress = match status {
            AnimeListStatus::Completed => total.unwrap_or(remote_progress.max(1)),
            _ => remote_progress.max(target_anime_progress(target, true)),
        };
        if let Some(r) = &remote {
            if r.status == status && r.progress == progress {
                return Ok(r.clone());
            }
        }
        let saved = self
            .save_entry(
                media_id,
                remote.as_ref().and_then(|r| r.list_id),
                status,
                progress,
                remote.is_none(),
                status == AnimeListStatus::Completed,
            )
            .await?;
        let mut binding = bindings.get(content_key).await?.unwrap_or_default();
        binding.anilist_media_id = Some(media_id);
        binding.anilist_list_id = saved.list_id;
        bindings.put(content_key, &binding).await?;
        Ok(saved)
    }

    async fn delete_binding_entry(&self, bindings: &TrackerBindings, content_key: &str) -> Result<()> {
        let Some(binding) = bindings.get(content_key).await? else {
            return Ok(());
        };
        let list_id = match binding.anilist_list_id {
            Some(id) => Some(id),
            None => match binding.anilist_media_id {
                Some(media_id) => {
                    let user_id = self.resolve_user_id().await?;
                    self.find_list_entry(user_id, media_id).await?.and_then(|r| r.list_id)
                }
                None => None,
            },
        };
        if let Some(id) = list_id {
            self.delete_entry_by_list_id(id).await?;
        }
        let mut binding = binding;
        binding.anilist_list_id = None;
        bindings.put(content_key, &binding).await?;
        Ok(())
    }

    pub async fn fetch_collection(&self, user_id: i64) -> Result<Vec<RemoteListEntry>> {
        let data = self
            .graphql(
                "collection",
                "query ($userId: Int) { MediaListCollection(userId: $userId, type: ANIME) { lists { entries { id status progress media { id episodes title { userPreferred } format } } } } }",
                json!({ "userId": user_id }),
            )
            .await?;
        let mut out = Vec::new();
        if let Some(lists) = data["MediaListCollection"]["lists"].as_array() {
            for list in lists {
                if let Some(entries) = list["entries"].as_array() {
                    for raw in entries {
                        if let Ok(entry) = serde_json::from_value::<AniListEntry>(raw.clone()) {
                            // Collection entries carry no total at the
                            // entry level; media.episodes fills it.
                            out.push(entry_to_remote(entry));
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

fn entry_to_remote(entry: AniListEntry) -> RemoteListEntry {
    let media_id = entry.media.as_ref().map(|m| m.id).unwrap_or(0);
    RemoteListEntry {
        provider_media_id: media_id,
        list_id: Some(entry.id),
        status: from_api_status(entry.status.as_deref().unwrap_or("")),
        progress: entry.progress.unwrap_or(0),
        total: entry.media.as_ref().and_then(|m| m.episodes),
        score: 0,
        title: entry.media.as_ref().map(|m| m.display_title()).unwrap_or_default(),
    }
}

fn entry_to_remote_keep_status(
    entry: AniListEntry,
    sent_status: AnimeListStatus,
    sent_progress: i64,
) -> RemoteListEntry {
    let status_missing = entry.status.is_none();
    let progress_missing = entry.progress.is_none();
    let mut remote = entry_to_remote(entry);
    if status_missing {
        remote.status = sent_status;
    }
    if progress_missing {
        remote.progress = sent_progress;
    }
    remote
}

fn parse_ymd(today: &str) -> (i64, i64, i64) {
    let mut parts = today.split('-');
    let year = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let month = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let day = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (year, month, day)
}

/// Content key for a target on the trait surface, which carries
/// no local content id: prefer a stable external id, fall back to
/// the normalized title slug. The inherent `sync_target` API
/// takes an explicit key from the caller (exact local id) and is
/// preferred where available.
pub fn content_key_for(target: &TrackTarget) -> String {
    let base = match (&target.external_ids.imdb_id, target.external_ids.tmdb_id) {
        (Some(imdb), _) => imdb.clone(),
        (None, Some(tmdb)) => format!("tmdb:{tmdb}"),
        (None, None) => super::normalize_anime_title(&target.title),
    };
    anime_content_key(&base, target.season, target.episode.is_some())
}

#[async_trait]
impl TrackingProviderApi for AnilistClient {
    fn provider_id(&self) -> &str {
        ANILIST_PROVIDER_ID
    }

    fn is_connected(&self) -> bool {
        self.token.is_some()
    }

    async fn fetch_snapshot(&self) -> Result<TrackingSnapshot> {
        let user_id = self.resolve_user_id().await?;
        let entries = self.fetch_collection(user_id).await?;
        let mut snapshot = TrackingSnapshot::default();
        for entry in entries {
            let media_type = if entry.total == Some(1) { "movie" } else { "series" };
            snapshot.library.push(LibraryItem {
                id: entry.provider_media_id.to_string(),
                media_type: media_type.to_string(),
                name: entry.title.clone(),
                saved_at_epoch_ms: 0,
                status: Some(entry.status.to_tracking()),
                ..Default::default()
            });
            if entry.progress > 0 {
                snapshot.watched.push(WatchedItem {
                    id: entry.provider_media_id.to_string(),
                    media_type: media_type.to_string(),
                    name: entry.title.clone(),
                    episode: Some(entry.progress),
                    marked_at_epoch_ms: 0,
                    ..Default::default()
                });
            }
        }
        Ok(snapshot)
    }

    async fn scrobble(
        &self,
        action: TrackingScrobbleAction,
        target: &TrackTarget,
        progress_percent: f64,
    ) -> Result<()> {
        let bindings = self.require_bindings()?;
        let key = content_key_for(target);
        match action {
            TrackingScrobbleAction::Start | TrackingScrobbleAction::Pause => {
                // Ensure a Watching entry exists (auto-adds when
                // unlisted) without advancing episode progress.
                self.sync_target(bindings, &key, target, false).await?;
            }
            TrackingScrobbleAction::Stop => {
                let completed = progress_percent >= 80.0;
                self.sync_target(bindings, &key, target, completed).await?;
            }
        }
        Ok(())
    }

    async fn add_history(&self, targets: &[TrackTarget]) -> Result<()> {
        let bindings = self.require_bindings()?;
        let mut first_err: Option<anyhow::Error> = None;
        for target in targets {
            let key = content_key_for(target);
            if let Err(e) = self.sync_target(bindings, &key, target, true).await {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    async fn remove_history(&self, targets: &[TrackTarget]) -> Result<()> {
        let bindings = self.require_bindings()?;
        let mut first_err: Option<anyhow::Error> = None;
        for target in targets {
            let key = content_key_for(target);
            if let Err(e) = self.delete_binding_entry(bindings, &key).await {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    async fn set_list_status(
        &self,
        target: &TrackTarget,
        status: TrackingListStatus,
    ) -> Result<()> {
        let bindings = self.require_bindings()?;
        let key = content_key_for(target);
        self.sync_status(bindings, &key, target, AnimeListStatus::from_tracking(status))
            .await?;
        Ok(())
    }
}
