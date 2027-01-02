//! HTTP core.
//!
//! Ports:
//! - `core/network/BackendRateLimit.kt` — cooldown coordinator + retry policy
//! - `core/network/SupabaseEndpointConfig.kt` — tested in ruvio-config
//! - `core/network/ApiHttpClient.kt` — 16 MiB bounded response bodies
//! - `SupabaseProvider`'s HttpRequestRetry wiring (safe-method retries only)
//!
//! Rust replacements: Ktor + OkHttp/Darwin engines → **reqwest + rustls**.
//! One engine everywhere (desktop/Android/iOS), which also removes the
//! Android-only `IPv4FirstDns` workaround — reqwest/hyper uses the system
//! resolver with dual-stack handling.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::Serialize;

use ruvio_config::{ServerConfiguration, SupabaseEndpoints};

pub const API_RESPONSE_MAX_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_RETRY_DELAY_MS: i64 = 1_000;
const MAXIMUM_FALLBACK_DELAY_MS: i64 = 30_000;
const MAXIMUM_JITTER_MS: i64 = 1_000;

/// RPC names that are safe to retry on POST (read-only), ported verbatim.
const SAFE_READ_RPC_NAMES: [&str; 8] = [
    "get_avatar_catalog",
    "get_member_profile_avatar_catalog",
    "get_member_profile_background_catalog",
    "get_my_member_access",
    "get_my_membership_overview",
    "get_sync_code",
    "get_sync_overview",
    "get_sync_owner",
];

pub fn is_retryable_backend_response(status: u16) -> bool {
    status == 429 || status == 503
}

pub fn should_apply_backend_cooldown(status: u16, retry_after: Option<&str>) -> bool {
    status == 429 || (status == 503 && retry_after.map(|v| !v.trim().is_empty()).unwrap_or(false))
}

pub fn is_safe_backend_retry_request(method: &str, encoded_path: &str) -> bool {
    if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") {
        return true;
    }
    if !method.eq_ignore_ascii_case("POST") {
        return false;
    }
    let rpc_name = encoded_path
        .split("/rpc/")
        .nth(1)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    rpc_name.starts_with("sync_pull_") || rpc_name.starts_with("sync_get_") || SAFE_READ_RPC_NAMES.contains(&rpc_name)
}

fn saturated_add(left: i64, right: i64) -> i64 {
    if right > 0 && left > i64::MAX - right { i64::MAX } else { left.saturating_add(right) }
}

fn saturated_mul(left: i64, right: i64) -> i64 {
    if right != 0 && left > i64::MAX / right { i64::MAX } else { left.saturating_mul(right) }
}

pub fn retry_after_delay_millis(retry_after_header: Option<&str>, now_epoch_ms: i64, fallback_delay_ms: i64) -> i64 {
    let value = retry_after_header.unwrap_or("").trim();
    let seconds_delay = value.parse::<i64>().ok().map(|s| saturated_mul(s.max(0), 1_000));
    let date_delay = if seconds_delay.is_none() && !value.is_empty() {
        parse_http_date_ms(value).map(|t| (t - now_epoch_ms).max(0))
    } else {
        None
    };
    seconds_delay.or(date_delay).unwrap_or(fallback_delay_ms.max(0))
}

pub fn backend_retry_delay_millis(retry_count: u32, retry_after_header: Option<&str>, now_epoch_ms: i64, jitter_ms: i64) -> i64 {
    let shift = retry_count.min(5);
    let exponential = (DEFAULT_RETRY_DELAY_MS << shift).min(MAXIMUM_FALLBACK_DELAY_MS);
    let retry_delay = retry_after_delay_millis(retry_after_header, now_epoch_ms, exponential);
    saturated_add(retry_delay, jitter_ms.clamp(0, MAXIMUM_JITTER_MS))
}

fn parse_http_date_ms(value: &str) -> Option<i64> {
    let dt = DateTime::parse_from_rfc2822(value).ok()?;
    Some(dt.timestamp_millis())
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Shared 429/cooldown state. Ports `BackendRateLimitCoordinator`.
#[derive(Debug, Default)]
pub struct BackendRateLimitCoordinator {
    cooldown_until_epoch_ms: AtomicI64,
}

impl BackendRateLimitCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, retry_after_header: Option<&str>) {
        let now = now_ms();
        let delay = retry_after_delay_millis(retry_after_header, now, DEFAULT_RETRY_DELAY_MS);
        let candidate = saturated_add(now, delay);
        let mut current = self.cooldown_until_epoch_ms.load(Ordering::SeqCst);
        while candidate > current {
            match self.cooldown_until_epoch_ms.compare_exchange(
                current,
                candidate,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    pub async fn await_permission(&self) {
        loop {
            let wait = self.cooldown_until_epoch_ms.load(Ordering::SeqCst) - now_ms();
            if wait <= 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(wait as u64)).await;
        }
    }

    pub fn clear(&self) {
        self.cooldown_until_epoch_ms.store(0, Ordering::SeqCst);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("response exceeds size limit ({max} bytes)")]
    TooLarge { max: usize },
    #[error("http {status}: {body}")]
    Http { status: u16, body: String },
}

pub type NetResult<T> = Result<T, NetError>;

/// The single HTTP client used by every Ruvio service. Holds the active
/// server configuration, the anon (publishable) key and, once signed in, the
/// access token (set by `ruvio-auth`).
#[derive(Clone)]
pub struct HttpCore {
    client: reqwest::Client,
    configuration: ServerConfiguration,
    endpoints: SupabaseEndpoints,
    rate_limit: std::sync::Arc<BackendRateLimitCoordinator>,
    access_token: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    user_agent: String,
}

impl HttpCore {
    pub fn new(configuration: ServerConfiguration, user_agent: String) -> NetResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(user_agent.clone())
            .build()
            .map_err(|e| NetError::Transport(e.to_string()))?;
        Self::with_client(client, configuration, user_agent)
    }

    pub fn with_client(client: reqwest::Client, configuration: ServerConfiguration, user_agent: String) -> NetResult<Self> {
        let endpoints = SupabaseEndpoints::from_configuration(&configuration);
        Ok(Self {
            client,
            configuration,
            endpoints,
            rate_limit: std::sync::Arc::new(BackendRateLimitCoordinator::new()),
            access_token: std::sync::Arc::new(std::sync::RwLock::new(None)),
            user_agent,
        })
    }

    pub fn configuration(&self) -> &ServerConfiguration {
        &self.configuration
    }

    pub fn endpoints(&self) -> &SupabaseEndpoints {
        &self.endpoints
    }

    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    pub fn rate_limit(&self) -> &BackendRateLimitCoordinator {
        &self.rate_limit
    }

    pub fn set_access_token(&self, token: Option<String>) {
        *self.access_token.write().unwrap() = token;
    }

    pub fn access_token(&self) -> Option<String> {
        self.access_token.read().unwrap().clone()
    }

    /// Authenticated request builder: apikey always, Authorization when a
    /// session exists (GoTrue/PostgREST contract shared by the Kotlin SDK).
    pub fn request(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        let mut builder = self.client.request(method, url);
        if !self.configuration.publishable_key.is_empty() {
            builder = builder.header("apikey", &self.configuration.publishable_key);
        }
        if let Some(token) = self.access_token() {
            builder = builder.bearer_auth(token);
        }
        builder
    }

    /// Send with backend semantics: await cooldown, record 429/503 cooldowns,
    /// read a bounded body. Returns (status, headers, body bytes).
    pub async fn send_bounded(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> NetResult<(u16, reqwest::header::HeaderMap, Vec<u8>)> {
        self.rate_limit.await_permission().await;
        let response = builder
            .send()
            .await
            .map_err(|e| NetError::Transport(e.to_string()))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let retry_after = headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        if should_apply_backend_cooldown(status, retry_after.as_deref()) {
            self.rate_limit.record(retry_after.as_deref());
        }
        let max = API_RESPONSE_MAX_BYTES as u64;
        if response.content_length().map(|len| len > max).unwrap_or(false) {
            return Err(NetError::TooLarge { max: API_RESPONSE_MAX_BYTES });
        }
        let bytes = read_bounded(response, API_RESPONSE_MAX_BYTES).await?;
        Ok((status, headers, bytes))
    }

    /// JSON convenience: on an origin failure (transport error or
    /// 502/503/504/52x) with a safe method, retries once against the fallback
    /// origin — the Kotlin HttpRequestRetry policy.
    pub async fn execute_json<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&serde_json::Value>,
    ) -> NetResult<(u16, T)> {
        let encoded_path = url::Url::parse(url)
            .map(|u| u.path().to_string())
            .unwrap_or_default();
        let safe = is_safe_backend_retry_request(method.as_str(), &encoded_path);
        let send = |core: HttpCore, req_url: String, method: reqwest::Method, body: Option<serde_json::Value>| async move {
            let mut builder = core.request(method, &req_url);
            if let Some(b) = &body {
                builder = builder.json(b);
            }
            core.send_bounded(builder).await
        };

        match send(self.clone(), url.to_string(), method.clone(), body.cloned()).await {
            Ok((status, _headers, bytes)) => {
                let retryable = is_retryable_backend_response(status);
                if safe && (retryable || self.endpoints.should_retry_with_fallback_status(url, status)) {
                    if let Some(fallback) = self.endpoints.fallback_url_for(url) {
                        if let Ok((s2, _, b2)) = send(self.clone(), fallback, method.clone(), body.cloned()).await {
                            return parse_json_body(s2, b2);
                        }
                    }
                }
                parse_json_body(status, bytes)
            }
            Err(NetError::Transport(text)) => {
                if safe && self.endpoints.should_retry_with_fallback_error(url, &text) {
                    if let Some(fallback) = self.endpoints.fallback_url_for(url) {
                        if let Ok((s2, _, b2)) = send(self.clone(), fallback, method, body.cloned()).await {
                            return parse_json_body(s2, b2);
                        }
                    }
                }
                Err(NetError::Transport(text))
            }
            Err(e) => Err(e),
        }
    }
}

fn parse_json_body<T: DeserializeOwned>(status: u16, bytes: Vec<u8>) -> NetResult<(u16, T)> {
    if bytes.is_empty() {
        return Err(NetError::Http { status, body: String::new() });
    }
    match serde_json::from_slice::<T>(&bytes) {
        Ok(v) => Ok((status, v)),
        Err(e) => Err(NetError::Http {
            status,
            // scrubbed: never embed raw response bodies in errors
            body: format!("invalid json: {e}"),
        }),
    }
}

/// Stream a response body with a hard byte cap (ports `readBoundedResponseBody`).
pub async fn read_bounded(response: reqwest::Response, max_bytes: usize) -> NetResult<Vec<u8>> {
    let mut stream = futures_util::StreamExt::fuse(response.bytes_stream());
    let mut out: Vec<u8> = Vec::new();
    while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
        let chunk = chunk.map_err(|e| NetError::Transport(e.to_string()))?;
        if out.len() + chunk.len() > max_bytes {
            return Err(NetError::TooLarge { max: max_bytes });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub async fn post_json<T: DeserializeOwned>(
    core: &HttpCore,
    url: &str,
    body: &serde_json::Value,
) -> NetResult<(u16, T)> {
    core.execute_json(reqwest::Method::POST, url, Some(body)).await
}

pub async fn get_json<T: DeserializeOwned>(core: &HttpCore, url: &str) -> NetResult<(u16, T)> {
    core.execute_json::<T>(reqwest::Method::GET, url, None).await
}

pub fn to_body_value<T: Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_retry_rules() {
        assert!(is_safe_backend_retry_request("GET", "/rest/v1/rpc/sync_pull_library"));
        assert!(is_safe_backend_retry_request("POST", "/rest/v1/rpc/sync_pull_library"));
        assert!(is_safe_backend_retry_request("POST", "/rest/v1/rpc/sync_get_watched_items_delta_cursor"));
        assert!(is_safe_backend_retry_request("POST", "/rest/v1/rpc/get_my_member_access"));
        assert!(!is_safe_backend_retry_request("POST", "/rest/v1/rpc/sync_push_library_items"));
        assert!(!is_safe_backend_retry_request("DELETE", "/rest/v1/library"));
    }

    #[test]
    fn retry_after_parsing() {
        assert_eq!(retry_after_delay_millis(Some("5"), 1_000, 999), 5_000);
        assert_eq!(retry_after_delay_millis(Some("garbage"), 1_000, 250), 250);
        assert_eq!(retry_after_delay_millis(None, 1_000, 250), 250);
    }

    #[test]
    fn cooldown_rules() {
        assert!(should_apply_backend_cooldown(429, None));
        assert!(should_apply_backend_cooldown(503, Some("3")));
        assert!(!should_apply_backend_cooldown(503, None));
        assert!(!should_apply_backend_cooldown(500, Some("3")));
    }
}

// Phase 2 HTTP client trait (docs/phase2-design.md §1.1).
pub mod http_client;
pub use http_client::redacted;
pub use http_client::{
    HttpClient, HttpError, RawHttpResponse, RequestOptions, ReqwestHttpClient,
    DEFAULT_MAX_BYTES, DEFAULT_TIMEOUT, TEXT_MAX_BYTES,
};

#[cfg(feature = "test-support")]
pub mod mock_http;
#[cfg(feature = "test-support")]
pub use mock_http::{CannedResponse, MockHttpClient, RecordedRequest};
