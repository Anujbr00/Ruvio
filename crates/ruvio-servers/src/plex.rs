//! Plex client.
//!
//! Token via plex.tv PIN flow (`POST https://plex.tv/api/v2/pins`, poll until
//! token issued), then `X-Plex-Token` against the server:
//! `GET /library/sections`, `GET /library/sections/{id}/all`,
//! `GET /library/metadata/{id}`, stream `/library/parts/{partId}/file`.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use ruvio_models::*;

use super::{ServerItem, ServerProvider, ServerSession};

pub const PLEX_CLIENT_ID: &str = "ruvio-plex-client";

pub struct PlexClient {
    base_url: String,
    client_name: String,
    client: reqwest::Client,
}

impl PlexClient {
    pub fn new(base_url: String, client_name: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client_name,
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    fn headers(&self, token: Option<&str>) -> Vec<(&str, String)> {
        let mut h = vec![
            ("X-Plex-Client-Identifier", PLEX_CLIENT_ID.to_string()),
            ("X-Plex-Product", self.client_name.clone()),
            ("X-Plex-Version", env!("CARGO_PKG_VERSION").to_string()),
            ("X-Plex-Platform", "Android".to_string()),
            ("Accept", "application/json".to_string()),
        ];
        if let Some(t) = token {
            h.push(("X-Plex-Token", t.to_string()));
        }
        h
    }

    async fn call(&self, method: reqwest::Method, path: &str, token: Option<&str>) -> Result<Value> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.request(method, &url);
        for (k, v) in self.headers(token) {
            req = req.header(k, v);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("Plex HTTP {status}: {text}");
        }
        Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) })
    }

    fn item_from_json(&self, v: &Value) -> ServerItem {
        let guid = v.get("Guid").and_then(|g| g.as_array()).cloned().unwrap_or_default();
        let find_guid = |prefix: &str| -> Option<String> {
            guid.iter()
                .filter_map(|g| g.as_object())
                .find(|g| g.get("id").and_then(|x| x.as_str()).map(|id| id.starts_with(prefix)).unwrap_or(false))
                .and_then(|g| g.get("id").and_then(|x| x.as_str()))
                .map(|id| id[prefix.len()..].to_string())
        };
        let thumb = v.get("thumb").and_then(|x| x.as_str()).map(|p| {
            if p.starts_with("http") { p.to_string() } else { format!("{}{}", self.base_url, p) }
        });
        let view_offset = v.get("viewOffset").and_then(|x| x.as_i64()).unwrap_or(0);
        let duration = v.get("duration").and_then(|x| x.as_i64()).unwrap_or(0);
        ServerItem {
            provider_id: super::PROVIDER_PLEX.to_string(),
            server_id: self.base_url.clone(),
            item_id: v.get("ratingKey").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            media_type: v.get("type").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            name: v.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            poster: thumb,
            background: v.get("art").and_then(|x| x.as_str()).map(|p| {
                if p.starts_with("http") { p.to_string() } else { format!("{}{}", self.base_url, p) }
            }),
            overview: v.get("summary").and_then(|x| x.as_str()).map(|s| s.to_string()),
            year: v.get("year").and_then(|x| x.as_i64()),
            external_ids: TrackingExternalIds {
                imdb_id: find_guid("imdb://"),
                tmdb_id: find_guid("tmdb://").and_then(|s| s.parse::<i64>().ok()),
                trakt_id: None,
                tvdb_id: find_guid("tvdb://").and_then(|s| s.parse::<i64>().ok()),
                simkl_id: None,
            },
            playback_position_ticks: (view_offset > 0).then(|| view_offset * 10_000),
            runtime_ticks: (duration > 0).then(|| duration * 10_000),
            is_played: v.get("viewCount").and_then(|x| x.as_i64()).unwrap_or(0) > 0,
            series_id: v.get("parentRatingKey").and_then(|x| x.as_str()).map(|s| s.to_string()),
            season: v.get("parentIndex").and_then(|x| x.as_i64()),
            episode: v.get("index").and_then(|x| x.as_i64()),
        }
    }

    fn media_items(&self, v: &Value) -> Vec<Value> {
        v.get("MediaContainer")
            .and_then(|c| c.get("Metadata"))
            .and_then(|m| m.as_array())
            .cloned()
            .unwrap_or_default()
    }
}

#[async_trait]
impl ServerProvider for PlexClient {
    fn provider_id(&self) -> &str {
        super::PROVIDER_PLEX
    }
    fn display_name(&self) -> &str {
        "Plex"
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }

    async fn authenticate(&self, _username: &str, _password: &str) -> Result<ServerSession> {
        // Plex does not use username/password against the server; the UI
        // drives the PIN flow below and stores the resulting token.
        bail!("Plex uses PIN sign-in (plex.tv), not username/password")
    }

    async fn libraries(&self, session: &ServerSession) -> Result<Vec<ServerLibrary>> {
        let value = self.call(reqwest::Method::GET, "/library/sections", Some(&session.access_token)).await?;
        let dirs = value
            .get("MediaContainer")
            .and_then(|c| c.get("Directory"))
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(dirs
            .iter()
            .map(|d| {
                let kind = match d.get("type").and_then(|x| x.as_str()) {
                    Some("movie") => ServerMediaKind::Movie,
                    Some("show") => ServerMediaKind::Series,
                    _ => ServerMediaKind::Mixed,
                };
                ServerLibrary {
                    id: d.get("key").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    name: d.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    kind,
                    selected: true,
                }
            })
            .collect())
    }

    async fn library_items(
        &self,
        session: &ServerSession,
        library_id: &str,
        start_index: usize,
        limit: usize,
    ) -> Result<Vec<ServerItem>> {
        let value = self
            .call(
                reqwest::Method::GET,
                &format!("/library/sections/{library_id}/all?X-Plex-Container-Start={start_index}&X-Plex-Container-Size={limit}"),
                Some(&session.access_token),
            )
            .await?;
        Ok(self.media_items(&value).iter().map(|v| self.item_from_json(v)).collect())
    }

    async fn item(&self, session: &ServerSession, item_id: &str) -> Result<ServerItem> {
        let value = self
            .call(reqwest::Method::GET, &format!("/library/metadata/{item_id}"), Some(&session.access_token))
            .await?;
        let items = self.media_items(&value);
        let first = items.first().ok_or_else(|| anyhow!("Plex item not found: {item_id}"))?;
        Ok(self.item_from_json(first))
    }

    fn playback_url(&self, session: &ServerSession, item_id: &str) -> String {
        format!(
            "{}/library/metadata/{}/play?X-Plex-Token={}",
            self.base_url, item_id, session.access_token
        )
    }

    async fn report_playback(
        &self,
        session: &ServerSession,
        item_id: &str,
        event: ServerPlaybackEventType,
        position_ms: i64,
        _duration_ms: Option<i64>,
        _play_method: ServerPlayMethod,
    ) -> Result<()> {
        let endpoint = match event {
            ServerPlaybackEventType::PlaybackStart => "playing",
            ServerPlaybackEventType::PlaybackProgress | ServerPlaybackEventType::PlaybackPaused | ServerPlaybackEventType::PlaybackResumed => "progress",
            ServerPlaybackEventType::PlaybackStopped => "stopped",
        };
        self.call(
            reqwest::Method::GET,
            &format!("/:/timeline?ratingKey={item_id}&key=%2Flibrary%2Fmetadata%2F{item_id}&state={endpoint}&time={position_ms}"),
            Some(&session.access_token),
        )
        .await?;
        Ok(())
    }

    async fn set_played(&self, session: &ServerSession, item_id: &str, played: bool) -> Result<()> {
        let endpoint = if played { "scrobble" } else { "unscrobble" };
        self.call(
            reqwest::Method::GET,
            &format!("/:/{endpoint}?identifier=com.plexapp.plugins.library&ratingKey={item_id}"),
            Some(&session.access_token),
        )
        .await?;
        Ok(())
    }
}

/// Plex PIN sign-in (plex.tv/api/v2/pins): create pin → user authorizes →
/// poll for token. Ports `features/settings/PlexSignInFlow.kt` contract.
pub async fn create_pin(client: &reqwest::Client) -> Result<(String, String)> {
    let resp = client
        .post("https://plex.tv/api/v2/pins")
        .header("X-Plex-Client-Identifier", PLEX_CLIENT_ID)
        .header("X-Plex-Product", "Ruvio")
        .header("Accept", "application/json")
        .json(&json!({ "strong": true }))
        .send()
        .await?;
    let value: Value = resp.json().await?;
    let pin_id = value.get("id").and_then(|v| v.as_i64()).ok_or_else(|| anyhow!("no pin id"))?;
    let code = value.get("code").and_then(|v| v.as_str()).unwrap_or("").to_string();
    Ok((pin_id.to_string(), code))
}

pub async fn poll_pin(client: &reqwest::Client, pin_id: &str) -> Result<Option<String>> {
    let url = format!("https://plex.tv/api/v2/pins/{pin_id}");
    let resp = client
        .get(&url)
        .header("X-Plex-Client-Identifier", PLEX_CLIENT_ID)
        .header("Accept", "application/json")
        .send()
        .await?;
    let value: Value = resp.json().await?;
    Ok(value.get("authToken").and_then(|v| v.as_str()).map(|s| s.to_string()))
}

pub fn plex_auth_url(code: &str) -> String {
    format!("https://app.plex.tv/auth#{code}")
}
