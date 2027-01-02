//! Trakt client.
//! Ports `features/trakt/*` wire layer: OAuth (code+refresh), headers
//! `trakt-api-version: 2` + `trakt-api-key` + Bearer, `/sync/*`, `/scrobble/*`.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use ruvio_models::*;

use super::{iso_from_epoch_ms, TrackTarget, TrackingProviderApi, TrackingSnapshot, OAuthTokenSet, TRAKT_PROVIDER_ID};

pub const TRAKT_BASE_URL: &str = "https://api.trakt.tv";
pub const TRAKT_AUTHORIZE_URL: &str = "https://trakt.tv/oauth/authorize";
const API_VERSION: &str = "2";
const WATCHED_PAGE_LIMIT: usize = 100;
const PLAYBACK_PAGE_LIMIT: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub struct TraktConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

pub struct TraktClient {
    config: TraktConfig,
    token: Option<OAuthTokenSet>,
    client: reqwest::Client,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    created_at: i64,
}

#[derive(Debug, Serialize)]
struct AuthorizationCodeRequest {
    code: String,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
    grant_type: String,
}

#[derive(Debug, Serialize)]
struct RefreshRequest {
    refresh_token: String,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
    grant_type: String,
}

impl TraktClient {
    pub fn new(config: TraktConfig) -> Self {
        Self {
            config,
            token: None,
            client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default(),
        }
    }

    pub fn with_token(config: TraktConfig, token: OAuthTokenSet) -> Self {
        Self { config, token: Some(token), client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default() }
    }

    pub fn token(&self) -> Option<&OAuthTokenSet> {
        self.token.as_ref()
    }

    /// `buildAuthorizationUrl(state)` port.
    pub fn authorization_url(&self, state: &str) -> String {
        format!(
            "{}?response_type=code&client_id={}&redirect_uri={}&state={}",
            TRAKT_AUTHORIZE_URL,
            percent(&self.config.client_id),
            percent(&self.config.redirect_uri),
            percent(state)
        )
    }

    async fn exchange(&self, body: Value) -> Result<OAuthTokenSet> {
        let resp = self
            .client
            .post(format!("{TRAKT_BASE_URL}/oauth/token"))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("Trakt token exchange failed: HTTP {status}");
        }
        let token: TokenResponse = resp.json().await?;
        Ok(OAuthTokenSet {
            access_token: token.access_token,
            refresh_token: token.refresh_token,
            expires_in: token.expires_in,
            scope: token.scope,
            created_at: token.created_at,
        })
    }

    pub async fn exchange_code(&mut self, code: &str) -> Result<OAuthTokenSet> {
        let req = AuthorizationCodeRequest {
            code: code.to_string(),
            client_id: self.config.client_id.clone(),
            client_secret: self.config.client_secret.clone(),
            redirect_uri: self.config.redirect_uri.clone(),
            grant_type: "authorization_code".to_string(),
        };
        let token = self.exchange(serde_json::to_value(req)?).await?;
        self.token = Some(token.clone());
        Ok(token)
    }

    pub async fn refresh(&mut self) -> Result<OAuthTokenSet> {
        let refresh_token = self.token.as_ref().map(|t| t.refresh_token.clone()).ok_or_else(|| anyhow!("no Trakt refresh token"))?;
        let req = RefreshRequest {
            refresh_token,
            client_id: self.config.client_id.clone(),
            client_secret: self.config.client_secret.clone(),
            redirect_uri: self.config.redirect_uri.clone(),
            grant_type: "refresh_token".to_string(),
        };
        let token = self.exchange(serde_json::to_value(req)?).await?;
        self.token = Some(token.clone());
        Ok(token)
    }

    fn headers(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut req = req
            .header("trakt-api-version", API_VERSION)
            .header("trakt-api-key", &self.config.client_id)
            .header("Content-Type", "application/json");
        if let Some(token) = &self.token {
            req = req.bearer_auth(&token.access_token);
        }
        req
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{TRAKT_BASE_URL}{path}");
        let mut req = self.headers(self.client.request(method, &url));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("Trakt HTTP {status}: {text}");
        }
        Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) })
    }

    async fn paged(&self, path: &str, limit: usize, extra_query: &str) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut page = 1usize;
        loop {
            let sep = if extra_query.is_empty() { "?" } else { "?" };
            let query = if extra_query.is_empty() {
                format!("page={page}&limit={limit}")
            } else {
                format!("{extra_query}&page={page}&limit={limit}")
            };
            let full = format!("{path}{sep}{query}");
            let value = self.call(reqwest::Method::GET, &full, None).await?;
            let Some(arr) = value.as_array() else { break };
            if arr.is_empty() {
                break;
            }
            out.extend(arr.iter().cloned());
            if arr.len() < limit {
                break;
            }
            page += 1;
            if page > 200 {
                break;
            }
        }
        Ok(out)
    }

    /// POST /sync/history body (TraktHistoryRequestDto port).
    pub fn history_body(targets: &[TrackTarget], with_watched_at: bool) -> Value {
        let mut movies: Vec<Value> = Vec::new();
        let mut episodes: Vec<Value> = Vec::new();
        for t in targets {
            let mut entry = json!({
                "title": t.title,
                "year": t.year,
                "ids": ids_json(&t.external_ids),
            });
            if with_watched_at {
                if let Some(at) = t.watched_at_epoch_ms {
                    entry["watched_at"] = json!(iso_from_epoch_ms(at));
                }
            }
            if t.media_type == "series" || t.season.is_some() {
                let season = t.season.unwrap_or(1);
                let episode = t.episode.unwrap_or(1);
                let mut ep = entry.clone();
                ep["season"] = json!(season);
                ep["number"] = json!(episode);
                episodes.push(json!({ "season": season, "episodes": [ep] }));
                // Trakt accepts shows[].seasons[].episodes[]; keep also flat for movies path.
                let _ = &mut ep;
            } else {
                movies.push(entry);
            }
        }
        let mut body = json!({});
        if !movies.is_empty() {
            body["movies"] = json!(movies);
        }
        if !episodes.is_empty() {
            // Group flat episode entries into shows shape.
            let mut shows: Vec<Value> = Vec::new();
            for t in targets.iter().filter(|t| t.media_type == "series" || t.season.is_some()) {
                let mut ep = json!({ "title": t.title, "year": t.year, "ids": ids_json(&t.external_ids) });
                if with_watched_at {
                    if let Some(at) = t.watched_at_epoch_ms {
                        ep["watched_at"] = json!(iso_from_epoch_ms(at));
                    }
                }
                shows.push(json!({
                    "title": t.title,
                    "year": t.year,
                    "ids": ids_json(&t.external_ids),
                    "seasons": [{ "number": t.season.unwrap_or(1), "episodes": [ep] }],
                }));
            }
            body["shows"] = json!(shows);
        }
        body
    }

    pub fn scrobble_body(action: TrackingScrobbleAction, target: &TrackTarget, progress_percent: f64) -> Value {
        let _ = action;
        let mut item = json!({
            "title": target.title,
            "year": target.year,
            "ids": ids_json(&target.external_ids),
        });
        if target.season.is_some() {
            item["season"] = json!(target.season.unwrap_or(1));
            item["number"] = json!(target.episode.unwrap_or(1));
        }
        let key = if target.season.is_some() { "episode" } else { "movie" };
        json!({ key: item, "progress": progress_percent.clamp(0.0, 100.0) })
    }

    async fn fetch_watched_items(&self) -> Result<Vec<WatchedItem>> {
        let mut out = Vec::new();
        let movies = self.paged("/sync/watched/movies", WATCHED_PAGE_LIMIT, "extended=metadata").await.unwrap_or_default();
        for m in &movies {
            if let Some(item) = decode_trakt_watched_movie(m) {
                out.push(item);
            }
        }
        let shows = self.paged("/sync/watched/shows", WATCHED_PAGE_LIMIT, "extended=metadata").await.unwrap_or_default();
        for s in &shows {
            out.extend(decode_trakt_watched_show(s));
        }
        Ok(out)
    }

    async fn fetch_playback(&self) -> Result<Vec<WatchProgressEntry>> {
        let mut out = Vec::new();
        for ty in ["movies", "episodes"] {
            let items = self.paged(&format!("/sync/playback/{ty}"), PLAYBACK_PAGE_LIMIT, "").await.unwrap_or_default();
            for item in &items {
                if let Some(entry) = decode_trakt_playback(item, ty) {
                    out.push(entry);
                }
            }
        }
        Ok(out)
    }
}

fn percent(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for b in value.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

pub fn ids_json(ids: &TrackingExternalIds) -> Value {
    let mut map = serde_json::Map::new();
    if let Some(v) = ids.trakt_id { map.insert("trakt".into(), json!(v)); }
    if let Some(v) = &ids.imdb_id { map.insert("imdb".into(), json!(v)); }
    if let Some(v) = ids.tmdb_id { map.insert("tmdb".into(), json!(v)); }
    if let Some(v) = ids.tvdb_id { map.insert("tvdb".into(), json!(v)); }
    if let Some(v) = ids.simkl_id { map.insert("simkl".into(), json!(v)); }
    Value::Object(map)
}

fn ids_from_json(v: &Value) -> TrackingExternalIds {
    let ids = v.get("ids");
    let get_i64 = |k: &str| ids.and_then(|i| i.get(k)).and_then(|x| x.as_i64());
    TrackingExternalIds {
        imdb_id: ids.and_then(|i| i.get("imdb")).and_then(|x| x.as_str()).map(|s| s.to_string()),
        tmdb_id: get_i64("tmdb"),
        trakt_id: get_i64("trakt"),
        tvdb_id: get_i64("tvdb"),
        simkl_id: get_i64("simkl"),
    }
}

pub fn decode_trakt_watched_movie(m: &Value) -> Option<WatchedItem> {
    let movie = m.get("movie")?;
    let ids = ids_from_json(movie);
    let id = ids.imdb_id.clone().or_else(|| ids.trakt_id.map(|v| format!("trakt:{v}")))?;
    Some(WatchedItem {
        extra: Default::default(),
        id,
        media_type: "movie".to_string(),
        name: movie.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        poster: None,
        release_info: movie.get("year").and_then(|v| v.as_i64()).map(|y| y.to_string()),
        season: None,
        episode: None,
        video_id: None,
        tracking_provider_id: Some(TRAKT_PROVIDER_ID.to_string()),
        tracking_provider_item_id: ids.trakt_id.map(|v| v.to_string()),
        tracking_source_url: movie.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()),
        marked_at_epoch_ms: m
            .get("last_watched_at")
            .and_then(|v| v.as_str())
            .and_then(super::epoch_ms_from_iso)
            .unwrap_or(0),
    })
}

pub fn decode_trakt_watched_show(s: &Value) -> Vec<WatchedItem> {
    let Some(show) = s.get("show") else { return Vec::new() };
    let show_ids = ids_from_json(show);
    let show_id = show_ids.imdb_id.clone().or_else(|| show_ids.trakt_id.map(|v| format!("trakt:{v}"))).unwrap_or_default();
    let mut out = Vec::new();
    if let Some(seasons) = s.get("seasons").and_then(|v| v.as_array()) {
        for season in seasons {
            let season_no = season.get("number").and_then(|v| v.as_i64());
            if let Some(eps) = season.get("episodes").and_then(|v| v.as_array()) {
                for ep in eps {
                    let ep_no = ep.get("number").and_then(|v| v.as_i64());
                    let ep_ids = ids_from_json(ep);
                    out.push(WatchedItem {
                        extra: Default::default(),
                        id: show_id.clone(),
                        media_type: "series".to_string(),
                        name: show.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        poster: None,
                        release_info: show.get("year").and_then(|v| v.as_i64()).map(|y| y.to_string()),
                        season: season_no,
                        episode: ep_no,
                        video_id: ep_ids.trakt_id.map(|v| format!("trakt:{v}")),
                        tracking_provider_id: Some(TRAKT_PROVIDER_ID.to_string()),
                        tracking_provider_item_id: ep_ids.trakt_id.map(|v| v.to_string()),
                        tracking_source_url: None,
                        marked_at_epoch_ms: ep
                            .get("last_watched_at")
                            .and_then(|v| v.as_str())
                            .and_then(super::epoch_ms_from_iso)
                            .unwrap_or(0),
                    });
                }
            }
        }
    }
    out
}

pub fn decode_trakt_playback(item: &Value, ty: &str) -> Option<WatchProgressEntry> {
    let progress = item.get("progress").and_then(|v| v.as_f64())?;
    let paused_at = item.get("paused_at").and_then(|v| v.as_str()).and_then(super::epoch_ms_from_iso).unwrap_or(0);
    if ty == "movies" {
        let movie = item.get("movie")?;
        let ids = ids_from_json(movie);
        let id = ids.imdb_id.clone().or_else(|| ids.trakt_id.map(|v| format!("trakt:{v}")))?;
        Some(WatchProgressEntry {
            extra: Default::default(),
            last_source_url: None,
            content_type: "movie".to_string(),
            parent_meta_id: id.clone(),
            parent_meta_type: "movie".to_string(),
            video_id: id,
            title: movie.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            logo: None, poster: None, background: None,
            season_number: None, episode_number: None, episode_title: None, episode_thumbnail: None,
            last_position_ms: 0,
            duration_ms: 0,
            last_updated_epoch_ms: paused_at,
            provider_name: Some("Trakt".to_string()),
            provider_addon_id: None,
            last_stream_title: None, last_stream_subtitle: None, pause_description: None,
            is_completed: false,
            progress_percent: Some(progress),
            completion_fraction: None,
            source: WATCH_PROGRESS_SOURCE_TRAKT_PLAYBACK.to_string(),
            tracking_provider_id: Some(TRAKT_PROVIDER_ID.to_string()),
            tracking_provider_item_id: item.get("id").map(|v| v.to_string()),
            tracking_source_url: None,
            progress_key: item.get("id").map(|v| format!("trakt_playback:{v}")),
            excluded_next_up_seasons: Default::default(),
        })
    } else {
        let episode = item.get("episode")?;
        let show = item.get("show")?;
        let show_ids = ids_from_json(show);
        let parent_id = show_ids.imdb_id.clone().or_else(|| show_ids.trakt_id.map(|v| format!("trakt:{v}")))?;
        let ep_ids = ids_from_json(episode);
        let season = episode.get("season").and_then(|v| v.as_i64());
        let episode_no = episode.get("number").and_then(|v| v.as_i64());
        Some(WatchProgressEntry {
            extra: Default::default(),
            last_source_url: None,
            content_type: "series".to_string(),
            parent_meta_id: parent_id.clone(),
            parent_meta_type: "series".to_string(),
            video_id: ep_ids.trakt_id.map(|v| format!("trakt:{v}")).unwrap_or_else(|| format!("{parent_id}:{season:?}:{episode_no:?}")),
            title: show.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            logo: None, poster: None, background: None,
            season_number: season, episode_number: episode_no,
            episode_title: episode.get("title").and_then(|v| v.as_str()).map(|s| s.to_string()),
            episode_thumbnail: None,
            last_position_ms: 0,
            duration_ms: 0,
            last_updated_epoch_ms: paused_at,
            provider_name: Some("Trakt".to_string()),
            provider_addon_id: None,
            last_stream_title: None, last_stream_subtitle: None, pause_description: None,
            is_completed: false,
            progress_percent: Some(progress),
            completion_fraction: None,
            source: WATCH_PROGRESS_SOURCE_TRAKT_PLAYBACK.to_string(),
            tracking_provider_id: Some(TRAKT_PROVIDER_ID.to_string()),
            tracking_provider_item_id: item.get("id").map(|v| v.to_string()),
            tracking_source_url: None,
            progress_key: item.get("id").map(|v| format!("trakt_playback:{v}")),
            excluded_next_up_seasons: Default::default(),
        })
    }
}

#[async_trait]
impl TrackingProviderApi for TraktClient {
    fn provider_id(&self) -> &str {
        TRAKT_PROVIDER_ID
    }
    fn is_connected(&self) -> bool {
        self.token.is_some()
    }

    async fn fetch_snapshot(&self) -> Result<TrackingSnapshot> {
        Ok(TrackingSnapshot {
            watched: self.fetch_watched_items().await?,
            library: Vec::new(),
            playback: self.fetch_playback().await?,
        })
    }

    async fn scrobble(&self, action: TrackingScrobbleAction, target: &TrackTarget, progress_percent: f64) -> Result<()> {
        if target.external_ids.trakt_id.is_none()
            && target.external_ids.imdb_id.is_none()
            && target.external_ids.tmdb_id.is_none()
            && target.external_ids.tvdb_id.is_none()
        {
            bail!("Trakt scrobble skipped: no valid Trakt ids");
        }
        let action_name = match action {
            TrackingScrobbleAction::Start => "start",
            TrackingScrobbleAction::Pause => "pause",
            TrackingScrobbleAction::Stop => "stop",
        };
        self.call(reqwest::Method::POST, &format!("/scrobble/{action_name}"), Some(Self::scrobble_body(action, target, progress_percent))).await?;
        Ok(())
    }

    async fn add_history(&self, targets: &[TrackTarget]) -> Result<()> {
        self.call(reqwest::Method::POST, "/sync/history", Some(Self::history_body(targets, true))).await?;
        Ok(())
    }

    async fn remove_history(&self, targets: &[TrackTarget]) -> Result<()> {
        self.call(reqwest::Method::POST, "/sync/history/remove", Some(Self::history_body(targets, false))).await?;
        Ok(())
    }

    async fn set_list_status(&self, target: &TrackTarget, status: TrackingListStatus) -> Result<()> {
        // Trakt has no generic status endpoint; map onto watchlist/collection.
        let path = match status {
            TrackingListStatus::PlanToWatch => "/sync/watchlist",
            _ => "/sync/collection",
        };
        let mut body = Self::history_body(&[target.clone()], false);
        if let Some(movies) = body.get_mut("movies").and_then(|v| v.as_array_mut()) {
            for m in movies.iter_mut() {
                if let Some(obj) = m.as_object_mut() {
                    obj.insert("progress".to_string(), json!(100));
                }
            }
        }
        self.call(reqwest::Method::POST, path, Some(body)).await?;
        Ok(())
    }
}
