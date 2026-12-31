//! Usenet engine sidecar client (UsenetSidecar.kt + UsenetEngineUrls.kt).
//!
//! The engine is a separate child process speaking loopback HTTP protocol 1
//! with a bearer token from its readiness line. Rust side: process hosting
//! is behind [`UsenetEngineHost`] — the caller supplies the engine binary
//! (today the prebuilt Go engine; a Rust replacement is a tracked gap).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use ruvio_models::stream::{StreamItem, StreamSubtitle};
use ruvio_models::usenet::UsenetConfiguration;

use super::urls::percent_encode_component;

/// NNTP server handed to the engine (UsenetProvider.serverUrl form).
pub type UsenetServerUrl = String;

/// Hosting of the engine process (UsenetEngineHost).
#[async_trait]
pub trait UsenetEngineHost: Send + Sync {
    /// Directory the engine may cache NZBs in.
    fn nzb_cache_dir(&self) -> String;
    /// PEM certificates the engine should trust additionally.
    fn certificates(&self) -> Vec<String> {
        Vec::new()
    }
    /// Start the engine with the bootstrap JSON; resolves to the readiness
    /// JSON `{"protocol":1,"port":N,"secret":"…"}` once listening.
    async fn start(&self, bootstrap_json: &str) -> Result<String>;
    async fn is_running(&self) -> bool;
    async fn stop(&self);
    async fn clear_nzb_cache(&self) {}
}

/// Preparation outcome (UsenetSidecar.Prepared).
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub stream: StreamItem,
    pub session_id: String,
    pub playback_url: String,
}

/// Why a preparation failed (UsenetPreparationException failure kinds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparationFailure {
    Engine,
    Provider,
    Source,
}

#[derive(Debug)]
pub struct PreparationError {
    pub failure: PreparationFailure,
    pub providers: Vec<String>,
    pub message: String,
}

impl std::fmt::Display for PreparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for PreparationError {}

fn failure_of(e: &anyhow::Error) -> PreparationFailure {
    match e.downcast_ref::<PreparationError>() {
        Some(p) => p.failure,
        None => PreparationFailure::Source,
    }
}

/// remembered engine ports (UsenetEngineUrls).
pub struct EnginePorts {
    ports: Mutex<Vec<u16>>,
}

impl Default for EnginePorts {
    fn default() -> Self {
        Self { ports: Mutex::new(Vec::new()) }
    }
}

impl EnginePorts {
    pub fn remember(&self, port: u16) {
        let mut ports = self.ports.lock().unwrap();
        ports.retain(|p| *p != port);
        ports.push(port);
        while ports.len() > 8 {
            ports.remove(0);
        }
    }

    pub fn contains(&self, port: u16) -> bool {
        self.ports.lock().unwrap().contains(&port)
    }

    pub fn is_session_url(&self, value: &str) -> bool {
        session_port(value).map(|p| self.contains(p)).unwrap_or(false)
    }

    pub fn is_subtitle_url(&self, value: &str) -> bool {
        subtitle_port(value).map(|p| self.contains(p)).unwrap_or(false)
    }
}

fn port_of(value: &str, kind: &str) -> Option<u16> {
    let prefix = format!("http://127.0.0.1:");
    let rest = value.strip_prefix(&prefix)?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 5 {
        return None;
    }
    let after = &rest[digits.len()..];
    let marker = format!("/{kind}/");
    if !after.starts_with(&marker) {
        return None;
    }
    let id = &after[marker.len()..];
    let id_len = id.chars().take_while(|c| c.is_ascii_hexdigit()).count();
    // session id: 48 hex chars
    let candidate: String = id.chars().take(48).collect();
    if candidate.len() == 48 && candidate.chars().all(|c| c.is_ascii_hexdigit() && (!c.is_ascii_uppercase() || c.is_ascii_digit())) {
        let _ = id_len;
        return digits.parse().ok();
    }
    None
}

pub fn session_port(value: &str) -> Option<u16> {
    port_of(value, "stream")
}

pub fn subtitle_port(value: &str) -> Option<u16> {
    port_of(value, "subtitle")
}

/// Percent-encode one path segment the way Android's Uri.encode does
/// (alphanumerics and `-_.!~*'()` kept).
fn encode_segment(segment: &str) -> String {
    let mut out = String::new();
    for b in segment.bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '!' | '~' | '\'' | '(' | ')' | '*') {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Build a playable stream URL from the engine's relative path.
pub fn engine_stream_url(endpoint: &str, session_id: &str, path: &str) -> String {
    let prefix = format!("/stream/{session_id}/");
    let remainder = path.strip_prefix(&prefix).unwrap_or(path);
    let encoded = remainder
        .split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/");
    format!("{endpoint}/stream/{session_id}/{encoded}")
}

/// Headers for the NZB fetch: stream's own, plus the download user-agent
/// when the configuration sets one (UsenetSidecar.nzbHeaders).
pub fn nzb_headers(stream: &StreamItem, config: &UsenetConfiguration) -> BTreeMap<String, String> {
    let mut headers: BTreeMap<String, String> = stream
        .behavior_hints
        .proxy_headers
        .as_ref()
        .and_then(|p| p.request.clone())
        .unwrap_or_default();
    let agent = config.download_user_agent.trim();
    if !agent.is_empty() && agent != ruvio_models::usenet::NUVIO_USER_AGENT {
        headers.insert("User-Agent".to_string(), agent.to_string());
    }
    headers
}

#[derive(Debug, Clone, Default)]
struct SessionTrace {
    session_id: String,
    profile: String,
     nzb_lookup_miss: bool,
}

pub struct UsenetSidecar {
    host: std::sync::Arc<dyn UsenetEngineHost>,
    settings: std::sync::Arc<dyn Fn() -> UsenetConfiguration + Send + Sync>,
    ports: EnginePorts,
    state: Mutex<SidecarState>,
    /// Requests the engine marks unplayable (nzb -> (failure, providers)).
    unplayable: Mutex<BTreeMap<String, (PreparationFailure, Vec<String>)>>,
    retired: Mutex<Vec<String>>,
}

#[derive(Debug, Default)]
struct SidecarState {
    endpoint: Option<String>,
    token: Option<String>,
    session_id: Option<String>,
    playback_url: Option<String>,
    started_profile: Option<String>,
}

impl UsenetSidecar {
    pub fn new(
        host: std::sync::Arc<dyn UsenetEngineHost>,
        settings: std::sync::Arc<dyn Fn() -> UsenetConfiguration + Send + Sync>,
    ) -> Self {
        Self {
            host,
            settings,
            ports: EnginePorts::default(),
            state: Mutex::new(SidecarState::default()),
            unplayable: Mutex::new(BTreeMap::new()),
            retired: Mutex::new(Vec::new()),
        }
    }

    /// Remembered ports for URL classification.
    pub fn ports(&self) -> &EnginePorts {
        &self.ports
    }

    pub fn is_unplayable(&self, nzb_url: &str) -> bool {
        self.unplayable.lock().unwrap().contains_key(nzb_url)
    }

    pub fn record_unplayable(&self, nzb_url: &str, failure: PreparationFailure, providers: Vec<String>) {
        self.unplayable.lock().unwrap().insert(nzb_url.to_string(), (failure, providers));
    }

    fn http(&self) -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(150))
            .connect_timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_default()
    }

    /// Ensure the engine is running with the current profile; returns the
    /// loopback endpoint. (UsenetSidecar.start)
    pub async fn ensure_started(&self, config: &UsenetConfiguration) -> Result<String> {
        {
            let state = self.state.lock().unwrap();
            if self.host.is_running().await
                && state.endpoint.is_some()
                && (state.started_profile.as_deref() == Some(config.profile.as_str()) || state.session_id.is_some())
            {
                return Ok(state.endpoint.clone().unwrap());
            }
        }
        self.stop_locked().await;
        let secret = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let memory_mib = match config.profile.as_str() {
            "low-memory" => 96,
            "throughput" => 224,
            _ => 144,
        };
        let bootstrap = json!({
            "token": secret,
            "nzbCacheDir": self.host.nzb_cache_dir(),
            "memoryMiB": memory_mib,
            "certificates": self.host.certificates(),
        })
        .to_string();
        let readiness = self.host.start(&bootstrap).await.map_err(|_| prep_error("The Usenet engine could not start.", PreparationFailure::Engine, vec![]))?;
        let readiness: Value = serde_json::from_str(&readiness).map_err(|_| prep_error("The Usenet engine could not start.", PreparationFailure::Engine, vec![]))?;
        let port = readiness.get("port").and_then(|p| p.as_u64()).unwrap_or(0);
        if readiness.get("protocol").and_then(|p| p.as_u64()) != Some(1) || port == 0 || port > 65535 {
            return Err(prep_error("The Usenet engine could not start.", PreparationFailure::Engine, vec![]));
        }
        let engine_secret = readiness
            .get("secret")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&secret)
            .to_string();
        let endpoint = format!("http://127.0.0.1:{port}");
        self.ports.remember(port as u16);
        {
            let mut state = self.state.lock().unwrap();
            state.started_profile = Some(config.profile.clone());
            state.endpoint = Some(endpoint.clone());
            state.token = Some(engine_secret);
        }
        Ok(endpoint)
    }

    async fn control(&self, path: &str, payload: &Value, delete: bool) -> Result<Value> {
        let (endpoint, token) = {
            let state = self.state.lock().unwrap();
            (state.endpoint.clone(), state.token.clone())
        };
        let (Some(endpoint), Some(token)) = (endpoint, token) else {
            bail!("The Usenet engine could not start.");
        };
        let url = format!("{endpoint}{path}");
        let client = self.http();
        let request = if delete {
            client.delete(&url).header("Authorization", format!("Bearer {token}"))
        } else {
            client
                .post(&url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Content-Type", "application/json")
                .body(payload.to_string())
        };
        let response = request.send().await.map_err(|e| anyhow!("{e}"))?;
        let status = response.status().as_u16();
        let failure_header = response
            .headers()
            .get("X-Usenet-Failure")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let providers_header = response
            .headers()
            .get("X-Usenet-Providers")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body_text = response.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            let failure = match failure_header.as_deref() {
                Some("configuration") => PreparationFailure::Engine,
                Some("provider") => PreparationFailure::Provider,
                _ => PreparationFailure::Source,
            };
            let providers = providers_header
                .as_deref()
                .map(|h| h.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            let message = if body_text.trim().is_empty() {
                format!("The Usenet engine answered HTTP {status}.")
            } else {
                body_text.chars().take(240).collect::<String>()
            };
            return Err(prep_error(&message, failure, providers));
        }
        if body_text.trim().is_empty() {
            return Ok(Value::Null);
        }
        let value: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
        Ok(value)
    }

    /// Prepare a stream for playback (UsenetSidecar.openLocked).
    pub async fn open(
        &self,
        stream: &StreamItem,
        servers: &[UsenetServerUrl],
        season: Option<i64>,
        episode: Option<i64>,
    ) -> Result<Prepared> {
        let config = (self.settings)();
        let nzb = stream.nzb_url.clone().unwrap_or_default();
        let endpoint = match self.ensure_started(&config).await {
            Ok(e) => e,
            Err(e) => {
                self.record_unplayable(&nzb, failure_of(&e), providers_of(&e));
                return Err(e);
            }
        };
        let previous_id = self.state.lock().unwrap().session_id.clone().unwrap_or_default();
        let mut payload = json!({
            "keepSessionId": previous_id,
            "cacheScope": "unscoped",
            "legacyCacheScope": "unscoped",
            "nzbUrl": nzb,
            "servers": servers,
            "headers": nzb_headers(stream, &config),
            "config": {
                "profile": config.profile,
                "readAhead": config.read_ahead,
                "maxConnections": config.max_connections,
                "fastMkvStartup": config.fast_mkv_startup,
                "fastNzbFetch": config.fast_nzb_fetch,
                "cacheNzb": config.cache_nzb,
                "allowPrivateNetwork": config.allow_private_network,
                "holeFilling": config.hole_filling,
                "maxMissingArticles": config.max_missing_articles,
                "maxConsecutiveMissing": config.max_consecutive_missing,
            },
        });
        if let Some(idx) = stream.file_idx {
            payload["fileIdx"] = json!(idx);
        }
        if let Some(include) = &stream.file_must_include {
            payload["fileMustInclude"] = json!(include);
        }
        if let (Some(s), Some(e)) = (season, episode) {
            payload["season"] = json!(s);
            payload["episode"] = json!(e);
        }
        let result = self.control("/sessions", &payload, false).await;
        let answer = match result {
            Ok(v) => v,
            Err(e) => {
                let failure = failure_of(&e);
                let providers = providers_of(&e);
                self.record_unplayable(&nzb, failure, providers.clone());
                if previous_id.is_empty() || !self.host.is_running().await {
                    self.stop_locked().await;
                }
                return Err(e);
            }
        };
        let new_id = answer.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let path = answer.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let valid_id = new_id.len() == 48 && new_id.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
        let valid_path = path.starts_with(&format!("/stream/{new_id}/"));
        if !valid_id || !valid_path {
            let err = prep_error("The Usenet engine answered unexpectedly.", PreparationFailure::Source, vec![]);
            self.record_unplayable(&nzb, PreparationFailure::Source, vec![]);
            return Err(err);
        }
        let filename = answer.get("filename").and_then(|v| v.as_str()).map(|s| s.to_string());
        let size = answer.get("size").and_then(|v| v.as_i64());
        let mut resolved = stream.clone();
        resolved.url = Some(engine_stream_url(&endpoint, &new_id, &path));
        resolved.nzb_servers = Vec::new();
        resolved.external_url = None;
        resolved.info_hash = None;
        if let Some(name) = &filename {
            resolved.behavior_hints.filename = Some(name.clone());
        }
        if let Some(sz) = size {
            resolved.behavior_hints.video_size = Some(sz);
        }
        resolved.behavior_hints.proxy_headers = None;
        // Native subtitles.
        if let Some(subs) = answer.get("subtitles").and_then(|v| v.as_array()) {
            let mut native: Vec<StreamSubtitle> = Vec::new();
            for sub in subs {
                let sid = sub.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                let name = sub.get("filename").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let lang = sub
                    .get("lang")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("und")
                    .to_string();
                native.push(StreamSubtitle {
                    url: format!(
                        "{endpoint}/subtitle/{new_id}/{sid}/{}",
                        percent_encode_component(&name)
                    ),
                    language: lang,
                    name: Some(name.clone()),
                    headers: None,
                });
            }
            resolved.external_subtitles.extend(native);
        }
        // Commit session state only after full validation.
        {
            let mut state = self.state.lock().unwrap();
            state.session_id = Some(new_id.clone());
            state.playback_url = resolved.url.clone();
        }
        if !previous_id.is_empty() && previous_id != new_id {
            self.retire(&previous_id);
        }
        let playback = resolved.url.clone().unwrap_or_default();
        Ok(Prepared { stream: resolved, session_id: new_id, playback_url: playback })
    }

    fn retire(&self, session_id: &str) {
        self.retired.lock().unwrap().push(session_id.to_string());
    }

    /// Best-effort DELETE of retired sessions (background cleanup in Kotlin).
    pub async fn cleanup_retired(&self) {
        let pending: Vec<String> = {
            let mut retired = self.retired.lock().unwrap();
            std::mem::take(&mut *retired)
        };
        for id in pending {
            let _ = self.control(&format!("/sessions/{id}"), &Value::Null, true).await;
        }
    }

    pub async fn release(&self) {
        let current = self.state.lock().unwrap().session_id.clone();
        if let Some(id) = current {
            self.retire(&id);
        }
        {
            let mut state = self.state.lock().unwrap();
            state.session_id = None;
            state.playback_url = None;
        }
        self.cleanup_retired().await;
    }

    pub async fn stop(&self) {
        self.stop_locked().await;
    }

    async fn stop_locked(&self) {
        {
            let mut state = self.state.lock().unwrap();
            state.endpoint = None;
            state.token = None;
            state.session_id = None;
            state.playback_url = None;
            state.started_profile = None;
        }
        self.retired.lock().unwrap().clear();
        self.host.stop().await;
    }

    /// First-frame diagnostics for the live session (UsenetSidecar.firstFrame).
    pub async fn diagnostics(&self) -> Option<Value> {
        let id = self.state.lock().unwrap().session_id.clone()?;
        self.control(&format!("/sessions/{id}/diagnostics"), &Value::Null, false).await.ok()
    }

    pub fn session_id(&self) -> Option<String> {
        self.state.lock().unwrap().session_id.clone()
    }

    pub fn playback_url(&self) -> Option<String> {
        self.state.lock().unwrap().playback_url.clone()
    }
}

fn prep_error(message: &str, failure: PreparationFailure, providers: Vec<String>) -> anyhow::Error {
    anyhow::Error::new(PreparationError { failure, providers, message: message.to_string() })
}

fn providers_of(e: &anyhow::Error) -> Vec<String> {
    e.downcast_ref::<PreparationError>().map(|p| p.providers.clone()).unwrap_or_default()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct EngineReadiness {
    pub protocol: i64,
    pub port: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_classify() {
        let ports = EnginePorts::default();
        ports.remember(18080);
        let id = "a".repeat(48);
        assert!(ports.is_session_url(&format!("http://127.0.0.1:18080/stream/{id}/file.mkv")));
        assert!(ports.is_subtitle_url(&format!("http://127.0.0.1:18080/subtitle/{id}/1/x.srt")));
        assert!(!ports.is_session_url(&format!("http://127.0.0.1:9999/stream/{id}/file.mkv")));
    }

    #[test]
    fn stream_url_encoding() {
        let id = "b".repeat(48);
        let url = engine_stream_url("http://127.0.0.1:8080", &id, &format!("/stream/{id}/BDMV/STREAM/00001.m2ts"));
        assert_eq!(url, format!("http://127.0.0.1:8080/stream/{id}/BDMV/STREAM/00001.m2ts"));
    }
}
