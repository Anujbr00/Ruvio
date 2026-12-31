//! Simkl client (PKCE OAuth).
//! Ports `features/simkl/*`: `SimklPkce.kt` (S256, base64url no padding),
//! `SimklAuthRepository.kt` (`/oauth/token` with code_verifier), sync/scrobble.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use ruvio_models::*;

use super::{iso_from_epoch_ms, TrackTarget, TrackingProviderApi, TrackingSnapshot, OAuthTokenSet, SIMKL_PROVIDER_ID};

pub const SIMKL_API_BASE_URL: &str = "https://api.simkl.com";
pub const SIMKL_AUTHORIZE_URL: &str = "https://simkl.com/oauth/authorize";

#[derive(Debug, Clone, PartialEq)]
pub struct SimklPkceMaterial {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

/// Ports `createSimklPkceMaterial`: verifier from 32 random bytes (base64url,
/// no padding, 43 chars), challenge = base64url(sha256(verifier)), state from
/// 16+ random bytes. Entropy is injected like Kotlin for testability.
pub fn create_pkce_material(verifier_entropy: &[u8], state_entropy: &[u8]) -> Result<SimklPkceMaterial> {
    if verifier_entropy.len() < 32 {
        bail!("PKCE verifier entropy must be at least 32 bytes");
    }
    if state_entropy.len() < 16 {
        bail!("OAuth state entropy must be at least 16 bytes");
    }
    let verifier = URL_SAFE_NO_PAD.encode(verifier_entropy);
    if !(43..=128).contains(&verifier.len()) {
        bail!("PKCE verifier must be 43-128 characters");
    }
    let digest = Sha256::digest(verifier.as_bytes());
    Ok(SimklPkceMaterial {
        challenge: URL_SAFE_NO_PAD.encode(digest),
        verifier,
        state: URL_SAFE_NO_PAD.encode(state_entropy),
    })
}

pub fn generate_pkce_material() -> Result<SimklPkceMaterial> {
    // uuid provides OS randomness via v4; two uuids = 32 bytes verifier entropy.
    let mut v = Vec::new();
    v.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    v.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    let mut s = Vec::new();
    s.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    create_pkce_material(&v, &s)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SimklConfig {
    pub client_id: String,
    pub redirect_uri: String,
    pub app_name: String,
}

pub struct SimklClient {
    config: SimklConfig,
    token: Option<OAuthTokenSet>,
    client: reqwest::Client,
}

#[derive(Debug, Serialize)]
struct AuthorizationCodeRequest {
    code: String,
    client_id: String,
    code_verifier: String,
    redirect_uri: String,
    grant_type: String,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
}

impl SimklClient {
    pub fn new(config: SimklConfig) -> Self {
        Self {
            config,
            token: None,
            client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default(),
        }
    }

    pub fn with_token(config: SimklConfig, token: OAuthTokenSet) -> Self {
        Self { config, token: Some(token), client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default() }
    }

    pub fn token(&self) -> Option<&OAuthTokenSet> {
        self.token.as_ref()
    }

    pub fn authorization_url(&self, pkce: &SimklPkceMaterial) -> String {
        format!(
            "{SIMKL_AUTHORIZE_URL}?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}",
            percent(&self.config.client_id),
            percent(&self.config.redirect_uri),
            percent(&pkce.challenge),
            percent(&pkce.state)
        )
    }

    async fn exchange(&self, body: Value) -> Result<OAuthTokenSet> {
        let resp = self
            .client
            .post(format!("{SIMKL_API_BASE_URL}/oauth/token"))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("Simkl token exchange failed: HTTP {status}");
        }
        let token: TokenResponse = resp.json().await?;
        Ok(OAuthTokenSet {
            access_token: token.access_token,
            refresh_token: token.refresh_token,
            expires_in: token.expires_in,
            scope: None,
            created_at: chrono::Utc::now().timestamp(),
        })
    }

    pub async fn exchange_code(&mut self, code: &str, verifier: &str) -> Result<OAuthTokenSet> {
        let req = AuthorizationCodeRequest {
            code: code.to_string(),
            client_id: self.config.client_id.clone(),
            code_verifier: verifier.to_string(),
            redirect_uri: self.config.redirect_uri.clone(),
            grant_type: "authorization_code".to_string(),
        };
        let token = self.exchange(serde_json::to_value(req)?).await?;
        self.token = Some(token.clone());
        Ok(token)
    }

    fn headers(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut req = req.header("Content-Type", "application/json");
        if !self.config.client_id.is_empty() {
            req = req.header("simkl-api-key", &self.config.client_id);
        }
        if let Some(token) = &self.token {
            req = req.bearer_auth(&token.access_token);
        }
        req
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{SIMKL_API_BASE_URL}{path}");
        let mut req = self.headers(self.client.request(method, &url));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("Simkl HTTP {status}: {text}");
        }
        Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) })
    }

    pub fn history_body(targets: &[TrackTarget]) -> Value {
        let mut movies: Vec<Value> = Vec::new();
        let mut shows: Vec<Value> = Vec::new();
        for t in targets {
            let ids = ids_json(&t.external_ids);
            let watched_at = t.watched_at_epoch_ms.map(iso_from_epoch_ms);
            if t.season.is_some() {
                let mut ep = json!({ "ids": ids });
                if let Some(at) = &watched_at { ep["watched_at"] = json!(at); }
                shows.push(json!({
                    "title": t.title,
                    "ids": ids,
                    "seasons": [{ "number": t.season.unwrap_or(1), "episodes": [{ "number": t.episode.unwrap_or(1), "watched_at": watched_at }] }],
                }));
            } else {
                let mut movie = json!({ "title": t.title, "ids": ids });
                if let Some(at) = &watched_at { movie["watched_at"] = json!(at); }
                movies.push(movie);
            }
        }
        let mut body = json!({});
        if !movies.is_empty() { body["movies"] = json!(movies); }
        if !shows.is_empty() { body["shows"] = json!(shows); }
        body
    }

    pub fn scrobble_body(action: TrackingScrobbleAction, target: &TrackTarget, progress_percent: f64) -> Value {
        let action_name = match action {
            TrackingScrobbleAction::Start => "start",
            TrackingScrobbleAction::Pause => "pause",
            TrackingScrobbleAction::Stop => "stop",
        };
        let mut body = json!({
            "action": action_name,
            "type": if target.season.is_some() { "episode" } else { "movie" },
            "ids": ids_json(&target.external_ids),
            "progress": progress_percent.clamp(0.0, 100.0),
        });
        if target.season.is_some() {
            body["season"] = json!(target.season.unwrap_or(1));
            body["episode"] = json!(target.episode.unwrap_or(1));
        }
        body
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
    if let Some(v) = ids.simkl_id { map.insert("simkl".into(), json!(v)); }
    if let Some(v) = &ids.imdb_id { map.insert("imdb".into(), json!(v)); }
    if let Some(v) = ids.tmdb_id { map.insert("tmdb".into(), json!(v)); }
    if let Some(v) = ids.tvdb_id { map.insert("tvdb".into(), json!(v)); }
    if let Some(v) = ids.trakt_id { map.insert("trakt".into(), json!(v)); }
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

#[async_trait]
impl TrackingProviderApi for SimklClient {
    fn provider_id(&self) -> &str {
        SIMKL_PROVIDER_ID
    }
    fn is_connected(&self) -> bool {
        self.token.is_some()
    }

    async fn fetch_snapshot(&self) -> Result<TrackingSnapshot> {
        // Simkl: GET /sync/history/{movies,shows} and /sync/playback.
        let mut watched: Vec<WatchedItem> = Vec::new();
        if let Ok(value) = self.call(reqwest::Method::GET, "/sync/history/movies", None).await {
            if let Some(arr) = value.as_array() {
                for m in arr {
                    let ids = ids_from_json(m);
                    let id = ids.imdb_id.clone().or_else(|| ids.simkl_id.map(|v| format!("simkl:{v}"))).unwrap_or_default();
                    if id.is_empty() { continue; }
                    watched.push(WatchedItem {
                        id,
                        media_type: "movie".to_string(),
                        name: m.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        poster: None,
                        release_info: m.get("year").and_then(|v| v.as_i64()).map(|y| y.to_string()),
                        season: None, episode: None, video_id: None,
                        attribution: TrackingAttribution {
                            provider_id: Some(SIMKL_PROVIDER_ID.to_string()),
                            provider_item_id: ids.simkl_id.map(|v| v.to_string()),
                            source_url: None,
                        },
                        marked_at_epoch_ms: m.get("watched_at").and_then(|v| v.as_str()).and_then(super::epoch_ms_from_iso).unwrap_or(0),
                    });
                }
            }
        }
        if let Ok(value) = self.call(reqwest::Method::GET, "/sync/history/shows?extended=full", None).await {
            if let Some(arr) = value.as_array() {
                for s in arr {
                    let ids = ids_from_json(s);
                    let show_id = ids.imdb_id.clone().or_else(|| ids.simkl_id.map(|v| format!("simkl:{v}"))).unwrap_or_default();
                    if let Some(seasons) = s.get("seasons").and_then(|v| v.as_array()) {
                        for season in seasons {
                            if let Some(eps) = season.get("episodes").and_then(|v| v.as_array()) {
                                for ep in eps {
                                    watched.push(WatchedItem {
                                        id: show_id.clone(),
                                        media_type: "series".to_string(),
                                        name: s.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                        poster: None,
                                        release_info: s.get("year").and_then(|v| v.as_i64()).map(|y| y.to_string()),
                                        season: season.get("number").and_then(|v| v.as_i64()),
                                        episode: ep.get("number").and_then(|v| v.as_i64()),
                                        video_id: ids_from_json(ep).simkl_id.map(|v| format!("simkl:{v}")),
                                        attribution: TrackingAttribution {
                                            provider_id: Some(SIMKL_PROVIDER_ID.to_string()),
                                            provider_item_id: ids_from_json(ep).simkl_id.map(|v| v.to_string()),
                                            source_url: None,
                                        },
                                        marked_at_epoch_ms: ep.get("watched_at").and_then(|v| v.as_str()).and_then(super::epoch_ms_from_iso).unwrap_or(0),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut playback: Vec<WatchProgressEntry> = Vec::new();
        if let Ok(value) = self.call(reqwest::Method::GET, "/sync/playback", None).await {
            if let Some(arr) = value.as_array() {
                for item in arr {
                    let progress = item.get("progress").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let ids = ids_from_json(item);
                    let parent_id = ids.imdb_id.clone().or_else(|| ids.simkl_id.map(|v| format!("simkl:{v}"))).unwrap_or_default();
                    let is_episode = item.get("season").is_some();
                    playback.push(WatchProgressEntry {
                        content_type: if is_episode { "series".into() } else { "movie".into() },
                        parent_meta_id: parent_id.clone(),
                        parent_meta_type: if is_episode { "series".into() } else { "movie".into() },
                        video_id: parent_id,
                        title: item.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        logo: None, poster: None, background: None,
                        season_number: item.get("season").and_then(|v| v.as_i64()),
                        episode_number: item.get("episode").and_then(|v| v.as_i64()),
                        episode_title: item.get("episode_title").and_then(|v| v.as_str()).map(|s| s.to_string()),
                        episode_thumbnail: None,
                        last_position_ms: 0, duration_ms: 0,
                        last_updated_epoch_ms: item.get("paused_at").and_then(|v| v.as_str()).and_then(super::epoch_ms_from_iso).unwrap_or(0),
                        provider_name: Some("Simkl".to_string()),
                        provider_addon_id: None,
                        last_stream_title: None, last_stream_subtitle: None, pause_description: None,
                        is_completed: false,
                        progress_percent: Some(progress),
                        completion_fraction: None,
                        source: WATCH_PROGRESS_SOURCE_SIMKL_PLAYBACK.to_string(),
                        attribution: TrackingAttribution {
                            provider_id: Some(SIMKL_PROVIDER_ID.to_string()),
                            provider_item_id: ids.simkl_id.map(|v| v.to_string()),
                            source_url: None,
                        },
                        progress_key: None,
                        excluded_next_up_seasons: Default::default(),
                    });
                }
            }
        }
        Ok(TrackingSnapshot { watched, library: Vec::new(), playback })
    }

    async fn scrobble(&self, action: TrackingScrobbleAction, target: &TrackTarget, progress_percent: f64) -> Result<()> {
        if target.external_ids.simkl_id.is_none()
            && target.external_ids.imdb_id.is_none()
            && target.external_ids.tmdb_id.is_none()
            && target.external_ids.tvdb_id.is_none()
        {
            bail!("Simkl scrobble skipped: no valid ids");
        }
        self.call(reqwest::Method::POST, "/scrobble", Some(Self::scrobble_body(action, target, progress_percent))).await?;
        Ok(())
    }

    async fn add_history(&self, targets: &[TrackTarget]) -> Result<()> {
        self.call(reqwest::Method::POST, "/sync/history", Some(Self::history_body(targets))).await?;
        Ok(())
    }

    async fn remove_history(&self, targets: &[TrackTarget]) -> Result<()> {
        self.call(reqwest::Method::POST, "/sync/history/remove", Some(Self::history_body(targets))).await?;
        Ok(())
    }

    async fn set_list_status(&self, target: &TrackTarget, status: TrackingListStatus) -> Result<()> {
        let list = match status {
            TrackingListStatus::PlanToWatch => "plantowatch",
            TrackingListStatus::Watching => "watching",
            TrackingListStatus::OnHold => "hold",
            TrackingListStatus::Completed => "completed",
            TrackingListStatus::Dropped => "dropped",
        };
        let mut body = Self::history_body(&[target.clone()]);
        body["list"] = json!(list);
        self.call(reqwest::Method::POST, "/sync/items", Some(body)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_material_shape() {
        let m = create_pkce_material(&vec![7u8; 32], &vec![9u8; 16]).unwrap();
        assert_eq!(m.verifier.len(), 43);
        assert!(!m.verifier.contains('='));
        assert!(!m.challenge.contains('='));
        assert_ne!(m.challenge, m.verifier);
    }
}
