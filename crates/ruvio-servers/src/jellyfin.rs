//! Jellyfin / Emby / MediaBrowser client (shared protocol).
//!
//! Auth header (MediaBrowser style):
//! `X-Emby-Authorization: MediaBrowser Client="…", Device="…", DeviceId="…", Version="…", Token="…"`
//! Endpoints: `POST /Users/AuthenticateByName`, `GET /Users/{id}/Views`,
//! `GET /Users/{id}/Items`, `GET /Items/{id}`, `POST /Sessions/Playing*`,
//! `POST /Users/{id}/PlayedItems/{itemId}`.

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use ruvio_models::*;

use super::{ms_to_ticks, ServerItem, ServerProvider, ServerSession};

pub struct JellyfinClient {
    provider_id: String,
    base_url: String,
    client_name: String,
    device_id: String,
    client: reqwest::Client,
}

impl JellyfinClient {
    pub fn new(provider_id: String, base_url: String, client_name: String) -> Self {
        Self {
            provider_id,
            base_url: base_url.trim_end_matches('/').to_string(),
            client_name,
            device_id: uuid::Uuid::new_v4().to_string(),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    fn auth_header(&self, token: Option<&str>) -> String {
        let mut parts = vec![
            format!("Client=\"{}\"", self.client_name),
            format!("Device=\"Ruvio\""),
            format!("DeviceId=\"{}\"", self.device_id),
            format!("Version=\"{}\"", env!("CARGO_PKG_VERSION")),
        ];
        if let Some(t) = token.filter(|t| !t.is_empty()) {
            parts.push(format!("Token=\"{t}\""));
        }
        format!("MediaBrowser {}", parts.join(", "))
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self
            .client
            .request(method, &url)
            .header("X-Emby-Authorization", self.auth_header(token));
        if let Some(token) = token {
            req = req.header("X-Emby-Token", token);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("{} HTTP {status}: {text}", self.provider_id);
        }
        Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) })
    }

    fn item_from_json(&self, v: &Value) -> ServerItem {
        let get_str = |name: &str| v.get(name).and_then(|x| x.as_str()).map(|s| s.to_string());
        let id = get_str("Id").unwrap_or_default();
        let media_type_raw = get_str("Type").unwrap_or_default();
        let media_type = match media_type_raw.as_str() {
            "Movie" => "movie",
            "Series" | "Season" | "Episode" => "series",
            "BoxSet" | "CollectionFolder" => "collection",
            other => other,
        }
        .to_string();
        let external = v.get("ProviderIds").and_then(|p| p.as_object());
        let external_ids = TrackingExternalIds {
            imdb_id: external.and_then(|p| p.get("Imdb")).and_then(|x| x.as_str()).map(|s| s.to_string()),
            tmdb_id: external.and_then(|p| p.get("Tmdb")).and_then(|x| x.as_str()).and_then(|s| s.parse::<i64>().ok()),
            trakt_id: None,
            tvdb_id: external.and_then(|p| p.get("Tvdb")).and_then(|x| x.as_str()).and_then(|s| s.parse::<i64>().ok()),
            simkl_id: None,
        };
        let user_data = v.get("UserData");
        let backdrop = v
            .get("BackdropImageTags")
            .and_then(|x| x.as_array())
            .and_then(|a| a.first())
            .and_then(|x| x.as_str())
            .map(|tag| format!("{}/Items/{}/Images/Backdrop/0?tag={}", self.base_url, id, tag));
        let poster = v
            .get("ImageTags")
            .and_then(|x| x.as_object())
            .and_then(|t| t.get("Primary"))
            .and_then(|x| x.as_str())
            .map(|tag| format!("{}/Items/{}/Images/Primary?tag={}", self.base_url, id, tag));
        ServerItem {
            provider_id: self.provider_id.clone(),
            server_id: self.base_url.clone(),
            item_id: id,
            media_type,
            name: get_str("Name").unwrap_or_default(),
            poster,
            background: backdrop,
            overview: get_str("Overview"),
            year: v.get("ProductionYear").and_then(|x| x.as_i64()),
            external_ids,
            playback_position_ticks: user_data.and_then(|u| u.get("PlaybackPositionTicks")).and_then(|x| x.as_i64()),
            runtime_ticks: v.get("RunTimeTicks").and_then(|x| x.as_i64()),
            is_played: user_data.and_then(|u| u.get("Played")).and_then(|x| x.as_bool()).unwrap_or(false),
            series_id: get_str("SeriesId"),
            season: v.get("ParentIndexNumber").and_then(|x| x.as_i64()),
            episode: v.get("IndexNumber").and_then(|x| x.as_i64()),
        }
    }
}

#[async_trait]
impl ServerProvider for JellyfinClient {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }
    fn display_name(&self) -> &str {
        match self.provider_id.as_str() {
            "emby" => "Emby",
            "mediabrowser" => "MediaBrowser",
            _ => "Jellyfin",
        }
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }

    async fn authenticate(&self, username: &str, password: &str) -> Result<ServerSession> {
        let value = self
            .call(
                reqwest::Method::POST,
                "/Users/AuthenticateByName",
                None,
                Some(json!({ "Username": username, "Pw": password })),
            )
            .await?;
        let token = value
            .get("AccessToken")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing AccessToken"))?
            .to_string();
        let user = value.get("User").cloned().unwrap_or(Value::Null);
        let user_id = user.get("Id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        Ok(ServerSession {
            access_token: token,
            user_id,
            username: user.get("Name").and_then(|v| v.as_str()).map(|s| s.to_string()),
        })
    }

    async fn libraries(&self, session: &ServerSession) -> Result<Vec<ServerLibrary>> {
        let value = self
            .call(reqwest::Method::GET, &format!("/Users/{}/Views", session.user_id), Some(&session.access_token), None)
            .await?;
        let items = value.get("Items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        Ok(items
            .iter()
            .map(|v| {
                let ty = v.get("Type").and_then(|x| x.as_str()).unwrap_or("");
                let kind = match ty {
                    "movies" | "Movie" => ServerMediaKind::Movie,
                    "tvshows" | "Series" => ServerMediaKind::Series,
                    "boxsets" | "BoxSet" => ServerMediaKind::Collection,
                    _ => ServerMediaKind::Mixed,
                };
                ServerLibrary {
                    id: v.get("Id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    name: v.get("Name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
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
                &format!(
                    "/Users/{}/Items?ParentId={}&StartIndex={}&Limit={}&Recursive=true&IncludeItemTypes=Movie,Series",
                    session.user_id, library_id, start_index, limit
                ),
                Some(&session.access_token),
                None,
            )
            .await?;
        let items = value.get("Items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        Ok(items.iter().map(|v| self.item_from_json(v)).collect())
    }

    async fn item(&self, session: &ServerSession, item_id: &str) -> Result<ServerItem> {
        let value = self
            .call(reqwest::Method::GET, &format!("/Users/{}/Items/{item_id}", session.user_id), Some(&session.access_token), None)
            .await?;
        Ok(self.item_from_json(&value))
    }

    fn playback_url(&self, session: &ServerSession, item_id: &str) -> String {
        format!(
            "{}/Videos/{}/stream.mp4?static=true&api_key={}",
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
        play_method: ServerPlayMethod,
    ) -> Result<()> {
        let (path, include_position) = match event {
            ServerPlaybackEventType::PlaybackStart => ("/Sessions/Playing", true),
            ServerPlaybackEventType::PlaybackProgress => ("/Sessions/Playing/Progress", true),
            ServerPlaybackEventType::PlaybackStopped => ("/Sessions/Playing/Stopped", true),
            ServerPlaybackEventType::PlaybackPaused => ("/Sessions/Playing/Progress", true),
            ServerPlaybackEventType::PlaybackResumed => ("/Sessions/Playing/Progress", true),
        };
        let mut body = json!({
            "ItemId": item_id,
            "PlayMethod": play_method.wire_name(),
            "CanSeek": true,
            "IsPaused": matches!(event, ServerPlaybackEventType::PlaybackPaused),
        });
        if include_position {
            body["PositionTicks"] = json!(ms_to_ticks(position_ms));
        }
        self.call(reqwest::Method::POST, path, Some(&session.access_token), Some(body)).await?;
        Ok(())
    }

    async fn set_played(&self, session: &ServerSession, item_id: &str, played: bool) -> Result<()> {
        let path = if played {
            format!("/Users/{}/PlayedItems/{item_id}", session.user_id)
        } else {
            format!("/Users/{}/PlayedItems/{item_id}/Delete", session.user_id)
        };
        self.call(reqwest::Method::POST, &path, Some(&session.access_token), None).await?;
        Ok(())
    }
}
