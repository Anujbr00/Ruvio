//! MyAnimeList client (anime adaptation of Mihon's
//! `data/track/myanimelist`: REST v2 search/find, single
//! `PUT /v2/anime/{id}/animelist` upsert, OAuth2 PKCE). Wire
//! layer only; decision rules shared with AniList in `super`.
//!
//! Auth: PKCE (`generate_pkce_material` from `simkl` — same S256
//! scheme). The shell opens `auth_url(&material)`, captures the
//! `code`, and calls `login_with_code`, which exchanges it and
//! validates via `/users/@me`. MAL requires the app's own client
//! id; without one the API returns a scrubbed 401-class error.
//! Errors never echo bodies, codes, or tokens.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

use ruvio_models::*;

use super::{
    anime_content_key, decide_anime_update, pick_anime_candidate, target_anime_progress,
    TrackTarget, TrackerBindings, TrackingProviderApi, TrackingSnapshot, MYANIMELIST_PROVIDER_ID,
    AnimeListStatus, AnimeMediaRef, OAuthTokenSet, RemoteListEntry,
};
use crate::simkl::{generate_pkce_material, SimklPkceMaterial};

pub const MAL_API_BASE: &str = "https://api.myanimelist.net/v2";
pub const MAL_AUTHORIZE_URL: &str = "https://myanimelist.net/v1/oauth2/authorize";
pub const MAL_TOKEN_URL: &str = "https://myanimelist.net/v1/oauth2/token";

#[derive(Debug, Clone, PartialEq)]
pub struct MalConfig {
    /// Registered MAL API client id (the app's own).
    pub client_id: String,
    pub redirect_uri: String,
    pub api_base_url: String,
    pub token_url: String,
}

impl MalConfig {
    pub fn new(client_id: impl Into<String>, redirect_uri: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            redirect_uri: redirect_uri.into(),
            api_base_url: MAL_API_BASE.to_string(),
            token_url: MAL_TOKEN_URL.to_string(),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.api_base_url = base_url.into();
        self
    }

    pub fn with_token_url(mut self, token_url: impl Into<String>) -> Self {
        self.token_url = token_url.into();
        self
    }
}

pub struct MyAnimeListClient {
    config: MalConfig,
    token: Option<OAuthTokenSet>,
    bindings: Option<TrackerBindings>,
    user_name: Mutex<Option<String>>,
    client: reqwest::Client,
}

#[derive(Debug, Clone, Deserialize)]
struct MalTitles {
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    ja: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct MalListStatus {
    #[serde(default)]
    status: Option<String>,
    #[serde(default, rename = "score")]
    score: Option<i64>,
    #[serde(default, rename = "num_episodes_watched")]
    num_episodes_watched: Option<i64>,
    #[serde(default, rename = "is_rewatching")]
    is_rewatching: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
struct MalAnime {
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    alternative_titles: Option<MalTitles>,
    #[serde(default)]
    media_type: Option<String>,
    #[serde(default)]
    num_episodes: Option<i64>,
    #[serde(default)]
    popularity: Option<i64>,
    #[serde(default, rename = "start_date")]
    start_date: Option<String>,
    #[serde(default, rename = "my_list_status")]
    my_list_status: Option<MalListStatus>,
}

impl MalAnime {
    fn to_ref(&self) -> AnimeMediaRef {
        let mut titles = vec![self.title.clone()];
        if let Some(alt) = &self.alternative_titles {
            if let Some(en) = &alt.en {
                titles.push(en.clone());
            }
            if let Some(ja) = &alt.ja {
                titles.push(ja.clone());
            }
        }
        AnimeMediaRef {
            provider_media_id: self.id,
            titles,
            format: self.media_type.clone().map(|m| media_type_to_format(&m)),
            year: self
                .start_date
                .as_deref()
                .and_then(|d| d.get(..4))
                .and_then(|y| y.parse().ok()),
            episodes: self.num_episodes.filter(|n| *n > 0),
            popularity: 0,
        }
    }

    fn display_title(&self) -> String {
        self.alternative_titles
            .as_ref()
            .and_then(|a| a.en.clone())
            .unwrap_or_else(|| self.title.clone())
    }
}

fn media_type_to_format(media_type: &str) -> String {
    // MAL media_type → AniList-style format vocabulary the shared
    // scorer understands. Unknown values pass through uppercased.
    match media_type {
        "tv" => "TV".to_string(),
        "movie" => "MOVIE".to_string(),
        "ova" => "OVA".to_string(),
        "ona" => "ONA".to_string(),
        "special" => "SPECIAL".to_string(),
        "music" => "MUSIC".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

#[derive(Debug, Deserialize)]
struct MalTokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    token_type: String,
}

#[derive(Debug, Deserialize)]
struct MalUser {
    id: i64,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct MalSearchResponse {
    #[serde(default)]
    data: Vec<MalNode>,
}

#[derive(Debug, Deserialize)]
struct MalNode {
    node: MalAnime,
}

#[derive(Debug, Deserialize)]
struct MalListResponse {
    #[serde(default)]
    data: Vec<MalListNode>,
}

#[derive(Debug, Deserialize)]
struct MalListNode {
    node: MalAnime,
    #[serde(default)]
    list_status: Option<MalListStatus>,
}

fn api_status(status: AnimeListStatus) -> (&'static str, bool) {
    match status {
        AnimeListStatus::Watching => ("watching", false),
        AnimeListStatus::Completed => ("completed", false),
        AnimeListStatus::Paused => ("on_hold", false),
        AnimeListStatus::Dropped => ("dropped", false),
        AnimeListStatus::Planning => ("plan_to_watch", false),
        AnimeListStatus::Repeating => ("watching", true),
    }
}

fn from_api_status(status: &str, is_rewatching: bool) -> AnimeListStatus {
    if is_rewatching {
        return AnimeListStatus::Repeating;
    }
    match status {
        "completed" => AnimeListStatus::Completed,
        "on_hold" => AnimeListStatus::Paused,
        "dropped" => AnimeListStatus::Dropped,
        "plan_to_watch" => AnimeListStatus::Planning,
        _ => AnimeListStatus::Watching,
    }
}

fn to_remote(anime: &MalAnime, list: Option<&MalListStatus>) -> Option<RemoteListEntry> {
    let list = list.or(anime.my_list_status.as_ref())?;
    Some(RemoteListEntry {
        provider_media_id: anime.id,
        list_id: Some(anime.id),
        status: from_api_status(
            list.status.as_deref().unwrap_or(""),
            list.is_rewatching.unwrap_or(false),
        ),
        progress: list.num_episodes_watched.unwrap_or(0),
        total: anime.num_episodes.filter(|n| *n > 0),
        score: list.score.unwrap_or(0),
        title: anime.display_title(),
    })
}

/// Re-exported PKCE material generation (S256, MAL-standard).
pub fn generate_mal_pkce_material() -> Result<SimklPkceMaterial> {
    generate_pkce_material()
}

impl MyAnimeListClient {
    pub fn new(config: MalConfig) -> Self {
        Self {
            config,
            token: None,
            bindings: None,
            user_name: Mutex::new(None),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    pub fn with_token(config: MalConfig, token: OAuthTokenSet) -> Self {
        let mut client = Self::new(config);
        client.token = Some(token);
        client
    }

    pub fn set_token(&mut self, token: OAuthTokenSet) {
        self.token = Some(token);
        *self.user_name.lock().expect("user_name lock") = None;
    }

    pub fn token(&self) -> Option<&OAuthTokenSet> {
        self.token.as_ref()
    }

    pub fn with_bindings(mut self, bindings: TrackerBindings) -> Self {
        self.bindings = Some(bindings);
        self
    }

    fn require_bindings(&self) -> Result<&TrackerBindings> {
        self.bindings
            .as_ref()
            .ok_or_else(|| anyhow!("myanimelist client has no tracker bindings configured"))
    }

    /// PKCE authorize URL (Mihon `MyAnimeListApi.authUrl`).
    pub fn auth_url(&self, material: &SimklPkceMaterial) -> String {
        format!(
            "{MAL_AUTHORIZE_URL}?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}",
            self.config.client_id,
            percent_encode(&self.config.redirect_uri),
            material.challenge,
            material.state
        )
    }

    /// Exchange the authorization code (validates via `/users/@me`).
    pub async fn login_with_code(&mut self, code: &str, verifier: &str) -> Result<OAuthTokenSet> {
        let form = [
            ("client_id", self.config.client_id.clone()),
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("code_verifier", verifier.to_string()),
            ("redirect_uri", self.config.redirect_uri.clone()),
        ];
        let resp = self
            .client
            .post(&self.config.token_url)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .form(&form)
            .send()
            .await
            .map_err(|_| anyhow!("myanimelist token exchange request failed"))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            bail!("myanimelist token failed: HTTP {status} (check client id / code)");
        }
        let parsed: MalTokenResponse = resp
            .json()
            .await
            .map_err(|_| anyhow!("myanimelist token: malformed response"))?;
        let token = OAuthTokenSet {
            access_token: parsed.access_token,
            refresh_token: parsed.refresh_token,
            expires_in: parsed.expires_in,
            scope: None,
            created_at: chrono::Utc::now().timestamp(),
        };
        self.set_token(token.clone());
        let _ = self.current_user().await?;
        Ok(token)
    }

    pub async fn refresh(&mut self) -> Result<OAuthTokenSet> {
        let refresh_token = self
            .token
            .as_ref()
            .map(|t| t.refresh_token.clone())
            .ok_or_else(|| anyhow!("myanimelist: no refresh token"))?;
        let form = [
            ("client_id", self.config.client_id.clone()),
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_token),
        ];
        let resp = self
            .client
            .post(&self.config.token_url)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .form(&form)
            .send()
            .await
            .map_err(|_| anyhow!("myanimelist refresh request failed"))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            bail!("myanimelist refresh failed: HTTP {status} (re-login required)");
        }
        let parsed: MalTokenResponse = resp
            .json()
            .await
            .map_err(|_| anyhow!("myanimelist refresh: malformed response"))?;
        let token = OAuthTokenSet {
            access_token: parsed.access_token,
            refresh_token: if parsed.refresh_token.is_empty() {
                self.token.as_ref().map(|t| t.refresh_token.clone()).unwrap_or_default()
            } else {
                parsed.refresh_token
            },
            expires_in: parsed.expires_in,
            scope: None,
            created_at: chrono::Utc::now().timestamp(),
        };
        self.set_token(token.clone());
        Ok(token)
    }

    pub async fn current_user(&self) -> Result<MalUser> {
        let body = self.get_json("/users/@me").await?;
        let user: MalUser = serde_json::from_value(body)
            .map_err(|_| anyhow!("myanimelist user: malformed response"))?;
        *self.user_name.lock().expect("user_name lock") = Some(user.name.clone());
        Ok(user)
    }

    pub fn user_name(&self) -> Option<String> {
        self.user_name.lock().expect("user_name lock").clone()
    }

    async fn bearer(&self) -> Result<String> {
        self.token
            .as_ref()
            .map(|t| t.access_token.clone())
            .ok_or_else(|| anyhow!("myanimelist not connected"))
    }

    async fn get_json(&self, path: &str) -> Result<serde_json::Value> {
        let token = self.bearer().await?;
        let url = format!("{}{path}", self.config.api_base_url);
        let resp = self
            .client
            .get(&url)
            .bearer_auth(&token)
            .header("X-MAL-CLIENT-ID", &self.config.client_id)
            .send()
            .await
            .map_err(|_| anyhow!("myanimelist GET request failed"))?;
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            bail!("myanimelist GET failed: HTTP {status} (token expired or invalid)");
        }
        if status == 429 {
            bail!("myanimelist GET failed: HTTP 429 (rate limited)");
        }
        if !(200..300).contains(&status) {
            bail!("myanimelist GET failed: HTTP {status}");
        }
        resp.json()
            .await
            .map_err(|_| anyhow!("myanimelist GET: malformed response"))
    }

    pub async fn search(&self, query: &str) -> Result<Vec<MalAnime>> {
        let q: String = query.chars().take(64).collect();
        let path = format!(
            "/anime?q={}&nsfw=true&limit=10&fields=id,title,alternative_titles,media_type,num_episodes,start_date",
            percent_encode(&q)
        );
        let body = self.get_json(&path).await?;
        let parsed: MalSearchResponse = serde_json::from_value(body)
            .map_err(|_| anyhow!("myanimelist search: malformed response"))?;
        Ok(parsed.data.into_iter().map(|n| n.node).collect())
    }

    pub async fn anime_by_id(&self, id: i64) -> Result<Option<MalAnime>> {
        let path = format!(
            "/anime/{id}?fields=id,title,alternative_titles,media_type,num_episodes,start_date,my_list_status{{status,score,num_episodes_watched,is_rewatching}}"
        );
        let body = self.get_json(&path).await?;
        if body.is_null() {
            return Ok(None);
        }
        Ok(serde_json::from_value(body).ok())
    }

    pub async fn find_list_entry(&self, media_id: i64) -> Result<Option<RemoteListEntry>> {
        let anime = self.anime_by_id(media_id).await?;
        Ok(anime.as_ref().and_then(|a| to_remote(a, None)))
    }

    async fn upsert_entry(
        &self,
        media_id: i64,
        status: AnimeListStatus,
        progress: i64,
        start_today: bool,
        finish_today: bool,
    ) -> Result<RemoteListEntry> {
        let token = self.bearer().await?;
        let (status_str, is_rewatching) = api_status(status);
        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let mut form: Vec<(&str, String)> = vec![
            ("status", status_str.to_string()),
            ("is_rewatching", is_rewatching.to_string()),
            ("num_episodes_watched", progress.to_string()),
        ];
        if start_today {
            form.push(("start_date", today.clone()));
        }
        if finish_today {
            form.push(("finish_date", today));
        }
        let url = format!("{}/anime/{media_id}/animelist", self.config.api_base_url);
        let resp = self
            .client
            .put(&url)
            .bearer_auth(&token)
            .header("X-MAL-CLIENT-ID", &self.config.client_id)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body_from_form(&form))
            .send()
            .await
            .map_err(|_| anyhow!("myanimelist upsert request failed"))?;
        let status_code = resp.status().as_u16();
        if status_code == 400 {
            // MAL 400 invalid_content: title not approved for lists.
            bail!("myanimelist upsert failed: HTTP 400 (title not approved for lists)");
        }
        if status_code == 401 || status_code == 403 {
            bail!("myanimelist upsert failed: HTTP {status_code} (token expired or invalid)");
        }
        if status_code == 429 {
            bail!("myanimelist upsert failed: HTTP 429 (rate limited)");
        }
        if !(200..300).contains(&status_code) {
            bail!("myanimelist upsert failed: HTTP {status_code}");
        }
        let body: Option<MalListStatus> = resp.json().await.ok();
        let anime = self.anime_by_id(media_id).await?;
        let mut remote = anime
            .as_ref()
            .and_then(|a| to_remote(a, body.as_ref()))
            .unwrap_or(RemoteListEntry {
                provider_media_id: media_id,
                list_id: Some(media_id),
                status,
                progress,
                total: None,
                score: 0,
                title: String::new(),
            });
        if body.is_some() {
            remote.status = status;
            remote.progress = progress;
        }
        Ok(remote)
    }

    async fn delete_entry(&self, media_id: i64) -> Result<()> {
        let token = self.bearer().await?;
        let url = format!("{}/anime/{media_id}/animelist", self.config.api_base_url);
        let resp = self
            .client
            .delete(&url)
            .bearer_auth(&token)
            .header("X-MAL-CLIENT-ID", &self.config.client_id)
            .send()
            .await
            .map_err(|_| anyhow!("myanimelist delete request failed"))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) && status != 404 {
            bail!("myanimelist delete failed: HTTP {status}");
        }
        Ok(())
    }

    async fn resolve(
        &self,
        bindings: &TrackerBindings,
        content_key: &str,
        target: &TrackTarget,
    ) -> Result<(i64, Option<i64>, Option<RemoteListEntry>)> {
        let binding = bindings.get(content_key).await?;
        let media_id = match binding.as_ref().and_then(|b| b.mal_id) {
            Some(id) => id,
            None => {
                let results = self.search(&target.title).await?;
                let refs: Vec<AnimeMediaRef> = results.iter().map(|m| m.to_ref()).collect();
                let is_movie = target.episode.is_none()
                    && target.season.is_none()
                    && matches!(target.media_type.as_str(), "movie" | "MOVIE");
                let picked = pick_anime_candidate(&refs, &target.title, target.year, is_movie)
                    .ok_or_else(|| anyhow!("myanimelist: no confident match"))?;
                picked.provider_media_id
            }
        };
        let anime = self.anime_by_id(media_id).await?;
        let total = anime.as_ref().and_then(|a| a.num_episodes).filter(|n| *n > 0);
        let remote = anime.as_ref().and_then(|a| to_remote(a, None));
        Ok((media_id, total.or_else(|| remote.as_ref().and_then(|r| r.total)), remote))
    }

    /// Scrobble one target (auto-add when unlisted; Mihon rules).
    pub async fn sync_target(
        &self,
        bindings: &TrackerBindings,
        content_key: &str,
        target: &TrackTarget,
        episode_completed: bool,
    ) -> Result<RemoteListEntry> {
        let (media_id, total, remote) = self.resolve(bindings, content_key, target).await?;
        let target_progress = target_anime_progress(target, episode_completed);
        let Some((status, progress)) = decide_anime_update(remote.as_ref(), target_progress, total) else {
            return Ok(remote.expect("no-op implies an existing remote entry"));
        };
        let saved = self
            .upsert_entry(
                media_id,
                status,
                progress,
                remote.is_none(),
                status == AnimeListStatus::Completed
                    && remote.as_ref().map(|r| r.status) != Some(AnimeListStatus::Completed),
            )
            .await?;
        let mut binding = bindings.get(content_key).await?.unwrap_or_default();
        binding.mal_id = Some(media_id);
        bindings.put(content_key, &binding).await?;
        Ok(saved)
    }

    pub async fn sync_status(
        &self,
        bindings: &TrackerBindings,
        content_key: &str,
        target: &TrackTarget,
        status: AnimeListStatus,
    ) -> Result<RemoteListEntry> {
        let (media_id, total, remote) = self.resolve(bindings, content_key, target).await?;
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
            .upsert_entry(
                media_id,
                status,
                progress,
                remote.is_none(),
                status == AnimeListStatus::Completed,
            )
            .await?;
        let mut binding = bindings.get(content_key).await?.unwrap_or_default();
        binding.mal_id = Some(media_id);
        bindings.put(content_key, &binding).await?;
        Ok(saved)
    }

    async fn delete_binding_entry(&self, bindings: &TrackerBindings, content_key: &str) -> Result<()> {
        let Some(binding) = bindings.get(content_key).await? else {
            return Ok(());
        };
        if let Some(media_id) = binding.mal_id {
            self.delete_entry(media_id).await?;
        }
        let mut binding = binding;
        binding.mal_id = None;
        bindings.put(content_key, &binding).await?;
        Ok(())
    }

    pub async fn fetch_user_list(&self) -> Result<Vec<RemoteListEntry>> {
        let mut fields = String::from(
            "/users/@me/animelist?limit=1000&fields=id,title,media_type,num_episodes,list_status{status,score,num_episodes_watched,is_rewatching}",
        );
        let body = self.get_json(&fields).await?;
        let parsed: MalListResponse = serde_json::from_value(body)
            .map_err(|_| anyhow!("myanimelist list: malformed response"))?;
        let mut out = Vec::new();
        for node in parsed.data {
            if let Some(remote) = to_remote(&node.node, node.list_status.as_ref()) {
                out.push(remote);
            }
        }
        Ok(out)
    }
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xF) as usize] as char);
        }
    }
    out
}

fn body_from_form(form: &[(&str, String)]) -> String {
    form.iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Content key for a target on the trait surface (see AniList's).
pub fn content_key_for(target: &TrackTarget) -> String {
    let base = match (&target.external_ids.imdb_id, target.external_ids.tmdb_id) {
        (Some(imdb), _) => imdb.clone(),
        (None, Some(tmdb)) => format!("tmdb:{tmdb}"),
        (None, None) => super::normalize_anime_title(&target.title),
    };
    anime_content_key(&base, target.season, target.episode.is_some())
}

#[async_trait]
impl TrackingProviderApi for MyAnimeListClient {
    fn provider_id(&self) -> &str {
        MYANIMELIST_PROVIDER_ID
    }

    fn is_connected(&self) -> bool {
        self.token.is_some()
    }

    async fn fetch_snapshot(&self) -> Result<TrackingSnapshot> {
        let entries = self.fetch_user_list().await?;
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
