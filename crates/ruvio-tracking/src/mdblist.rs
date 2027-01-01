//! MDBList client.
//! Ports `features/mdblist/*` wire layer: API-key auth (`?apikey=` +
//! `Authorization: Bearer` on user endpoints), ratings by IMDb id,
//! watchlist/library sync, scrobble.

use anyhow::{bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use ruvio_models::*;

use super::{iso_from_epoch_ms, TrackTarget, TrackingProviderApi, TrackingSnapshot, MDBLIST_PROVIDER_ID};

pub const MDBLIST_BASE_URL: &str = "https://api.mdblist.com";

#[derive(Debug, Clone, PartialEq)]
pub struct MdbListCredential {
    pub value: String,
}

pub struct MdbListClient {
    api_key: String,
    access_token: Option<String>,
    client: reqwest::Client,
}

impl MdbListClient {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            access_token: None,
            client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default(),
        }
    }

    pub fn with_access_token(api_key: String, access_token: String) -> Self {
        Self { api_key, access_token: Some(access_token), client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default() }
    }

    pub fn is_configured(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    async fn call(&self, method: reqwest::Method, path: &str, with_api_key: bool, body: Option<Value>) -> Result<Value> {
        let mut url = format!("{MDBLIST_BASE_URL}{path}");
        if with_api_key && !self.api_key.is_empty() {
            url.push_str(&format!("{}apikey={}", if path.contains('?') { "&" } else { "?" }, percent(&self.api_key)));
        }
        let mut req = self.client.request(method, &url).header("Content-Type", "application/json");
        if let Some(token) = &self.access_token {
            req = req.bearer_auth(token);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("MDBList HTTP {status}: {text}");
        }
        Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) })
    }

    /// Ratings document for an IMDb id (`/imdb/{type}/{imdbId}/`).
    pub async fn fetch_ratings(&self, media_type: &str, imdb_id: &str) -> Result<Value> {
        let ty = if media_type == "series" { "show" } else { "movie" };
        self.call(reqwest::Method::GET, &format!("/imdb/{ty}/{imdb_id}/?append_to_response=keyword"), true, None).await
    }

    /// Rotten Tomatoes aggregate rating (0–100) extraction.
    pub fn rotten_tomatoes_score(ratings: &Value) -> Option<i64> {
        let rt = ratings.get("ratings")?.get("rottentomatoes")?;
        rt.get("score")
            .and_then(|v| v.as_i64())
            .or_else(|| rt.get("audience_score").and_then(|v| v.as_i64()))
    }

    pub fn history_body(targets: &[TrackTarget]) -> Value {
        let mut items: Vec<Value> = Vec::new();
        for t in targets {
            let mut item = json!({
                "title": t.title,
                "ids": ids_json(&t.external_ids),
            });
            if let Some(at) = t.watched_at_epoch_ms {
                item["watched_at"] = json!(iso_from_epoch_ms(at));
            }
            if t.season.is_some() {
                item["season"] = json!(t.season.unwrap_or(1));
                item["episode"] = json!(t.episode.unwrap_or(1));
                item["type"] = json!("episode");
            } else {
                item["type"] = json!(t.media_type);
            }
            items.push(item);
        }
        json!({ "items": items })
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
    if let Some(v) = &ids.imdb_id { map.insert("imdb".into(), json!(v)); }
    if let Some(v) = ids.tmdb_id { map.insert("tmdb".into(), json!(v)); }
    if let Some(v) = ids.trakt_id { map.insert("trakt".into(), json!(v)); }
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

#[async_trait]
impl TrackingProviderApi for MdbListClient {
    fn provider_id(&self) -> &str {
        MDBLIST_PROVIDER_ID
    }
    fn is_connected(&self) -> bool {
        self.is_configured()
    }

    async fn fetch_snapshot(&self) -> Result<TrackingSnapshot> {
        let mut watched: Vec<WatchedItem> = Vec::new();
        let mut playback: Vec<WatchProgressEntry> = Vec::new();
        if let Ok(value) = self.call(reqwest::Method::GET, "/watchlist", true, None).await {
            if let Some(arr) = value.as_array() {
                for item in arr {
                    let ids = ids_from_json(item);
                    let id = ids.imdb_id.clone().or_else(|| ids.trakt_id.map(|v| format!("trakt:{v}"))).unwrap_or_default();
                    if id.is_empty() { continue; }
                    let is_episode = item.get("season").is_some();
                    if is_episode || item.get("type").and_then(|v| v.as_str()) == Some("episode") {
                        playback.push(WatchProgressEntry {
                            extra: Default::default(),
                            last_source_url: None,
                            content_type: "series".to_string(),
                            parent_meta_id: id.clone(),
                            parent_meta_type: "series".to_string(),
                            video_id: id.clone(),
                            title: item.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            logo: None, poster: None, background: None,
                            season_number: item.get("season").and_then(|v| v.as_i64()),
                            episode_number: item.get("episode").and_then(|v| v.as_i64()),
                            episode_title: None, episode_thumbnail: None,
                            last_position_ms: 0, duration_ms: 0,
                            last_updated_epoch_ms: item.get("watched_at").and_then(|v| v.as_str()).and_then(super::epoch_ms_from_iso).unwrap_or(0),
                            provider_name: Some("MDBList".to_string()),
                            provider_addon_id: None,
                            last_stream_title: None, last_stream_subtitle: None, pause_description: None,
                            is_completed: false,
                            progress_percent: item.get("progress").and_then(|v| v.as_f64()),
                            completion_fraction: None,
                            source: WATCH_PROGRESS_SOURCE_MDBLIST_PLAYBACK.to_string(),
                            tracking_provider_id: Some(MDBLIST_PROVIDER_ID.to_string()),
                            tracking_provider_item_id: ids.trakt_id.map(|v| v.to_string()),
                            tracking_source_url: None,
                            progress_key: None,
                            excluded_next_up_seasons: Default::default(),
                        });
                    } else {
                        watched.push(WatchedItem {
                            extra: Default::default(),
                            id,
                            media_type: item.get("type").and_then(|v| v.as_str()).unwrap_or("movie").to_string(),
                            name: item.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            poster: None,
                            release_info: item.get("year").and_then(|v| v.as_i64()).map(|y| y.to_string()),
                            season: None, episode: None, video_id: None,
                            tracking_provider_id: Some(MDBLIST_PROVIDER_ID.to_string()),
                            tracking_provider_item_id: ids.trakt_id.map(|v| v.to_string()),
                            tracking_source_url: None,
                            marked_at_epoch_ms: item.get("watched_at").and_then(|v| v.as_str()).and_then(super::epoch_ms_from_iso).unwrap_or(0),
                        });
                    }
                }
            }
        }
        Ok(TrackingSnapshot { watched, library: Vec::new(), playback })
    }

    async fn scrobble(&self, action: TrackingScrobbleAction, target: &TrackTarget, progress_percent: f64) -> Result<()> {
        let action_name = match action {
            TrackingScrobbleAction::Start => "start",
            TrackingScrobbleAction::Pause => "pause",
            TrackingScrobbleAction::Stop => "stop",
        };
        let mut body = json!({
            "action": action_name,
            "ids": ids_json(&target.external_ids),
            "progress": progress_percent.clamp(0.0, 100.0),
        });
        if target.season.is_some() {
            body["season"] = json!(target.season.unwrap_or(1));
            body["episode"] = json!(target.episode.unwrap_or(1));
        }
        self.call(reqwest::Method::POST, "/scrobble", true, Some(body)).await?;
        Ok(())
    }

    async fn add_history(&self, targets: &[TrackTarget]) -> Result<()> {
        self.call(reqwest::Method::POST, "/history", true, Some(Self::history_body(targets))).await?;
        Ok(())
    }

    async fn remove_history(&self, targets: &[TrackTarget]) -> Result<()> {
        self.call(reqwest::Method::DELETE, "/history", true, Some(Self::history_body(targets))).await?;
        Ok(())
    }

    async fn set_list_status(&self, target: &TrackTarget, status: TrackingListStatus) -> Result<()> {
        let mut body = Self::history_body(&[target.clone()]);
        body["status"] = json!(status.wire_value());
        self.call(reqwest::Method::POST, "/watchlist", true, Some(body)).await?;
        Ok(())
    }
}
