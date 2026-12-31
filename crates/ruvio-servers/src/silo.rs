//! Silo client — SIMPLIFIED RECONSTRUCTION, not yet wire-compatible.
//!
//! The real Silo API is `/api/v2` (device-code + password auth, profiles,
//! catalog/home/watch/playback endpoints, snake_case fields, RFC 9457
//! problem `type` codes) — see `features/servers/silo/` in the Kotlin tree
//! and docs/rust-port-gaps.md. This client keeps the Rust `ServerProvider`
//! trait compiling behind a small JSON-shaped facade so the rest of the
//! backend can be wired; it must be rewritten against `/api/v2` before
//! Silo servers work.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use ruvio_models::*;

use super::{ServerItem, ServerProvider, ServerSession};

pub struct SiloClient {
    base_url: String,
    client: reqwest::Client,
}

#[derive(Debug)]
pub struct SiloProblem {
    pub status: u16,
    pub title: String,
    pub detail: String,
}

impl SiloProblem {
    pub fn from_response(status: u16, value: &Value) -> Self {
        Self {
            status,
            title: value.get("title").and_then(|v| v.as_str()).unwrap_or("Silo error").to_string(),
            detail: value
                .get("detail")
                .and_then(|v| v.as_str())
                .or_else(|| value.get("message").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string(),
        }
    }
}

impl std::fmt::Display for SiloProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Silo {} {}: {}", self.status, self.title, self.detail)
    }
}

impl SiloClient {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    fn api_base(&self) -> String {
        if self.base_url.ends_with("/api/v1") {
            self.base_url.clone()
        } else {
            format!("{}/api/v1", self.base_url)
        }
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value> {
        let url = format!("{}{}", self.api_base(), path);
        let mut req = self.client.request(method, &url).header("Accept", "application/json");
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        let value: Value = if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) };
        if !(200..300).contains(&(status as i32)) {
            return Err(anyhow!("{}", SiloProblem::from_response(status, &value)));
        }
        Ok(value)
    }

    fn item_from_json(&self, v: &Value) -> ServerItem {
        let ext = v.get("externalIds").and_then(|x| x.as_object());
        ServerItem {
            provider_id: super::PROVIDER_SILO.to_string(),
            server_id: self.base_url.clone(),
            item_id: v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            media_type: v.get("category").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            name: v.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            poster: v.get("poster").and_then(|x| x.as_str()).map(|s| s.to_string()),
            background: v.get("backdrop").and_then(|x| x.as_str()).map(|s| s.to_string()),
            overview: v.get("overview").and_then(|x| x.as_str()).map(|s| s.to_string()),
            year: v.get("year").and_then(|x| x.as_i64()),
            external_ids: TrackingExternalIds {
                imdb_id: ext.and_then(|m| m.get("imdb")).and_then(|x| x.as_str()).map(|s| s.to_string()),
                tmdb_id: ext.and_then(|m| m.get("tmdb")).and_then(|x| x.as_i64()),
                trakt_id: ext.and_then(|m| m.get("trakt")).and_then(|x| x.as_i64()),
                tvdb_id: None,
                simkl_id: None,
            },
            playback_position_ticks: v
                .get("progressSeconds")
                .and_then(|x| x.as_i64())
                .map(|s| s * 10_000_000),
            runtime_ticks: v
                .get("runtimeMinutes")
                .and_then(|x| x.as_i64())
                .map(|m| m * 60 * 10_000_000),
            is_played: v.get("played").and_then(|x| x.as_bool()).unwrap_or(false),
            series_id: v.get("seriesId").and_then(|x| x.as_str()).map(|s| s.to_string()),
            season: v.get("season").and_then(|x| x.as_i64()),
            episode: v.get("episode").and_then(|x| x.as_i64()),
        }
    }
}

#[async_trait]
impl ServerProvider for SiloClient {
    fn provider_id(&self) -> &str {
        super::PROVIDER_SILO
    }
    fn display_name(&self) -> &str {
        "Silo"
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }

    async fn authenticate(&self, username: &str, password: &str) -> Result<ServerSession> {
        let value = self
            .call(reqwest::Method::POST, "/auth/login", None, Some(json!({ "username": username, "password": password })))
            .await?;
        let token = value
            .get("token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing token"))?
            .to_string();
        Ok(ServerSession {
            access_token: token,
            user_id: value.get("userId").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            username: Some(username.to_string()),
        })
    }

    async fn libraries(&self, session: &ServerSession) -> Result<Vec<ServerLibrary>> {
        let value = self.call(reqwest::Method::GET, "/libraries", Some(&session.access_token), None).await?;
        let items = value.as_array().cloned().unwrap_or_default();
        Ok(items
            .iter()
            .map(|v| ServerLibrary {
                id: v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                name: v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                kind: ServerMediaKind::Mixed,
                selected: true,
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
                &format!("/libraries/{library_id}/items?offset={start_index}&limit={limit}"),
                Some(&session.access_token),
                None,
            )
            .await?;
        let items = value
            .get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_else(|| value.as_array().cloned().unwrap_or_default());
        Ok(items.iter().map(|v| self.item_from_json(v)).collect())
    }

    async fn item(&self, session: &ServerSession, item_id: &str) -> Result<ServerItem> {
        let value = self.call(reqwest::Method::GET, &format!("/items/{item_id}"), Some(&session.access_token), None).await?;
        Ok(self.item_from_json(&value))
    }

    fn playback_url(&self, session: &ServerSession, item_id: &str) -> String {
        format!("{}/items/{}/stream?token={}", self.api_base(), item_id, session.access_token)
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
        let (path, body) = match event {
            ServerPlaybackEventType::PlaybackStart => ("/playback/start", json!({ "itemId": item_id, "positionSeconds": position_ms / 1000 })),
            ServerPlaybackEventType::PlaybackProgress | ServerPlaybackEventType::PlaybackPaused | ServerPlaybackEventType::PlaybackResumed => {
                ("/playback/progress", json!({ "itemId": item_id, "positionSeconds": position_ms / 1000 }))
            }
            ServerPlaybackEventType::PlaybackStopped => ("/playback/stop", json!({ "itemId": item_id, "positionSeconds": position_ms / 1000 })),
        };
        self.call(reqwest::Method::POST, path, Some(&session.access_token), Some(body)).await?;
        Ok(())
    }

    async fn set_played(&self, session: &ServerSession, item_id: &str, played: bool) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            &format!("/items/{}/played", item_id),
            Some(&session.access_token),
            Some(json!({ "played": played })),
        )
        .await?;
        Ok(())
    }
}
