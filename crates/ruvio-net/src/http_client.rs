//! Generic HTTP client trait (Phase 2 §1.1, docs/phase2-design.md).
//!
//! Kotlin grounding for the defaults:
//! - Body cap: `DefaultRawHttpResponseMaxBytes = 1024 * 1024`
//!   (features/addons/AddonPlatform.kt:23, default param at :46;
//!   enforced on Android in `httpRequestRaw` via `readAtMostBytes`,
//!   AddonPlatform.android.kt:328).
//! - Transport timeouts: 60s connect/read/write
//!   (AddonPlatform.android.kt:117-119; iOS Ktor HttpTimeout 60s at
//!   AddonPlatform.ios.kt:86-88).
//! - The addon text path (`httpGetText` → `executeTextRequest`,
//!   AddonPlatform.android.kt:204) reads via `readResponseBody`
//!   (:201-202) capped at `API_RESPONSE_MAX_BYTES` = 16 MiB
//!   (core/network/ApiHttpClient.kt:10), appending "\n...[truncated]"
//!   past the cap. (iOS `httpGetText` is uncapped `bodyAsText()`,
//!   AddonPlatform.ios.kt:99-113; Rust follows the Android ceiling.)
//! - Caller timeouts stay at call sites (subtitle loader:
//!   `withTimeoutOrNull(10_000L)`, AddonSubtitleLoader.kt:118).

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;

use crate::{read_bounded, NetError};

/// Kotlin `DefaultRawHttpResponseMaxBytes` (AddonPlatform.kt:23).
pub const DEFAULT_MAX_BYTES: usize = 1024 * 1024;
/// Kotlin transport timeout (AddonPlatform.android.kt:117-119).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Kotlin text-path ceiling: `API_RESPONSE_MAX_BYTES = 16 * 1024 * 1024`
/// (core/network/ApiHttpClient.kt:10), applied by `readResponseBody`
/// (features/addons/AddonPlatform.android.kt:201-202). Past the cap
/// Kotlin truncates + appends "\n...[truncated]"; Rust surfaces
/// `HttpError::TooLarge` instead, which the subtitle loader maps to
/// the same empty result the truncated JSON parse would produce.
pub const TEXT_MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RequestOptions {
    pub timeout: Duration,
    pub max_bytes: usize,
    pub headers: Vec<(String, String)>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            max_bytes: DEFAULT_MAX_BYTES,
            headers: Vec::new(),
        }
    }
}

impl RequestOptions {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            ..Self::default()
        }
    }

    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("http status {0}")]
    Status(u16),
    #[error("timeout")]
    Timeout,
    #[error("connect: {0}")]
    Connect(String),
    #[error("response exceeds size limit ({max} bytes)")]
    TooLarge { max: usize },
    #[error("transport: {0}")]
    Body(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

fn map_net_error(err: NetError) -> HttpError {
    match err {
        NetError::TooLarge { max } => HttpError::TooLarge { max },
        NetError::Transport(msg) => HttpError::Body(msg),
        NetError::Http { status, body } => HttpError::Body(format!("http {status}: {body}")),
    }
}

fn map_reqwest_error(err: reqwest::Error) -> HttpError {
    if err.is_timeout() {
        HttpError::Timeout
    } else if err.is_connect() {
        HttpError::Connect(err.to_string())
    } else {
        HttpError::Body(err.to_string())
    }
}

#[async_trait]
pub trait HttpClient: Send + Sync {
    async fn get_text(&self, url: &str, opts: &RequestOptions) -> Result<String, HttpError> {
        let bytes = self.get_bytes(url, opts).await?;
        String::from_utf8(bytes).map_err(|e| HttpError::Body(format!("invalid utf-8: {e}")))
    }

    async fn get_bytes(&self, url: &str, opts: &RequestOptions) -> Result<Vec<u8>, HttpError>;

    async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        opts: &RequestOptions,
    ) -> Result<serde_json::Value, HttpError>;

    async fn download_to_file(
        &self,
        url: &str,
        dest: &Path,
        opts: &RequestOptions,
    ) -> Result<(), HttpError>;
}

/// The default `HttpClient`: one reqwest engine, per-call timeouts and
/// bounded reads. Holds no per-request state beyond the client.
#[derive(Debug, Clone)]
pub struct ReqwestHttpClient {
    client: reqwest::Client,
}

impl Default for ReqwestHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestHttpClient {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .build()
                .unwrap_or_default(),
        }
    }

    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    fn request(
        &self,
        method: reqwest::Method,
        url: &str,
        opts: &RequestOptions,
    ) -> reqwest::RequestBuilder {
        let mut req = self.client.request(method, url);
        for (name, value) in &opts.headers {
            req = req.header(name, value);
        }
        req
    }

    async fn send_checked(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, HttpError> {
        let resp = req.send().await.map_err(map_reqwest_error)?;
        let status = resp.status();
        if !status.is_success() {
            return Err(HttpError::Status(status.as_u16()));
        }
        Ok(resp)
    }
}

#[async_trait]
impl HttpClient for ReqwestHttpClient {
    async fn get_bytes(&self, url: &str, opts: &RequestOptions) -> Result<Vec<u8>, HttpError> {
        let fut = async {
            let resp = self
                .send_checked(self.request(reqwest::Method::GET, url, opts))
                .await?;
            read_bounded(resp, opts.max_bytes)
                .await
                .map_err(map_net_error)
        };
        match tokio::time::timeout(opts.timeout, fut).await {
            Ok(result) => result,
            Err(_) => Err(HttpError::Timeout),
        }
    }

    async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        opts: &RequestOptions,
    ) -> Result<serde_json::Value, HttpError> {
        let fut = async {
            let req = self
                .request(reqwest::Method::POST, url, opts)
                .json(body);
            let resp = self.send_checked(req).await?;
            let bytes = read_bounded(resp, opts.max_bytes)
                .await
                .map_err(map_net_error)?;
            serde_json::from_slice(&bytes)
                .map_err(|e| HttpError::Body(format!("invalid json response: {e}")))
        };
        match tokio::time::timeout(opts.timeout, fut).await {
            Ok(result) => result,
            Err(_) => Err(HttpError::Timeout),
        }
    }

    async fn download_to_file(
        &self,
        url: &str,
        dest: &Path,
        opts: &RequestOptions,
    ) -> Result<(), HttpError> {
        use tokio::io::AsyncWriteExt;

        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let mut tmp_os = dest.as_os_str().to_os_string();
        tmp_os.push(".part");
        let tmp = PathBuf::from(tmp_os);

        let result = async {
            let mut resp = self
                .send_checked(self.request(reqwest::Method::GET, url, opts))
                .await?;
            let mut file = tokio::fs::File::create(&tmp).await?;
            let mut written: usize = 0;
            while let Some(chunk) = resp.chunk().await.map_err(map_reqwest_error)? {
                written += chunk.len();
                if written > opts.max_bytes {
                    return Err(HttpError::TooLarge {
                        max: opts.max_bytes,
                    });
                }
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            Ok::<(), HttpError>(())
        };

        let outcome = match tokio::time::timeout(opts.timeout, result).await {
            Ok(r) => r,
            Err(_) => Err(HttpError::Timeout),
        };
        match outcome {
            Ok(()) => {
                tokio::fs::rename(&tmp, dest).await?;
                Ok(())
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                Err(e)
            }
        }
    }
}

// ---- Log redaction (Phase 2 §1.6) ----

/// Query-parameter names whose values are masked by [`redacted`].
const REDACTED_PARAMS: &[&str] = &[
    "api_key", "apikey", "api-key", "token", "access_token", "refresh_token",
    "auth", "password", "passwd", "pwd", "secret", "key", "sig",
    "signature", "session", "session_id", "sessionid", "pin",
    "credential", "credentials",
];

/// Mask secret material in a string destined for logs: URL userinfo
/// passwords (`user:pass@` → `user:***@`) and values of secret-named
/// query parameters (`token=...` → `token=***`). Structure (hosts,
/// paths, non-secret params) is preserved for debuggability. Strings
/// without URL-like spans pass through unchanged.
pub fn redacted(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    loop {
        let Some(pos) = rest.find("://") else {
            out.push_str(rest);
            break;
        };
        let bytes = rest.as_bytes();
        let mut start = pos;
        while start > 0
            && (bytes[start - 1].is_ascii_alphanumeric()
                || matches!(bytes[start - 1], b'+' | b'-' | b'.'))
        {
            start -= 1;
        }
        let mut end = pos + 3;
        while end < rest.len() {
            let c = bytes[end] as char;
            if c.is_whitespace() || c == '"' || c == '<' {
                break;
            }
            end += 1;
        }
        out.push_str(&rest[..start]);
        out.push_str(&redact_url_span(&rest[start..end]));
        rest = &rest[end..];
    }
    out
}

fn redact_url_span(url: &str) -> String {
    let Some(scheme_end) = url.find("://").map(|i| i + 3) else {
        return url.to_string();
    };
    let (scheme, rest) = url.split_at(scheme_end);
    let (before_frag, frag) = match rest.find('#') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    let auth_end = before_frag
        .find(|c| c == '/' || c == '?')
        .unwrap_or(before_frag.len());
    let (authority, tail) = before_frag.split_at(auth_end);
    let authority = match authority.rfind('@') {
        Some(at) => {
            let userinfo = &authority[..at];
            match userinfo.split_once(':') {
                Some((user, _pass)) => format!("{user}:***@{}", &authority[at + 1..]),
                None => authority.to_string(),
            }
        }
        None => authority.to_string(),
    };
    let mut cleaned_tail = tail.to_string();
    if let Some(q) = tail.find('?') {
        let (p, query) = tail.split_at(q + 1);
        let masked: Vec<String> = query
            .split('&')
            .map(|pair| {
                let name = pair.split('=').next().unwrap_or("");
                if REDACTED_PARAMS.contains(&name.to_lowercase().as_str()) {
                    format!("{name}=***")
                } else {
                    pair.to_string()
                }
            })
            .collect();
        cleaned_tail = format!("{p}{}", masked.join("&"));
    }
    let mut out = format!("{scheme}{authority}{cleaned_tail}");
    if let Some(f) = frag {
        out.push_str(f);
    }
    out
}

#[cfg(test)]
mod redaction_tests {
    use super::redacted;

    #[test]
    fn masks_userinfo_password_and_secret_params() {
        assert_eq!(
            redacted("https://user:s3cret@host:8443/p?api_key=AK&mode=1"),
            "https://user:***@host:8443/p?api_key=***&mode=1"
        );
        assert_eq!(
            redacted("get https://h/x?token=abc&ok=1 done"),
            "get https://h/x?token=***&ok=1 done"
        );
    }

    #[test]
    fn leaves_plain_text_and_clean_urls_unchanged() {
        assert_eq!(redacted("nothing to hide"), "nothing to hide");
        assert_eq!(
            redacted("https://h/x?mode=1#frag"),
            "https://h/x?mode=1#frag"
        );
        // Userinfo without password is not masked.
        assert_eq!(redacted("https://user@h/"), "https://user@h/");
    }
}
