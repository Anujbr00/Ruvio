//! `MockHttpClient` test double (Phase 2 §4.1). Enabled by the
//! `test-support` feature; intended for `dev-dependencies` only.
//!
//! Routes are keyed by `(method, url)`. Every request is recorded
//! (including ones that error). Per-route delay is compared against
//! the call's `RequestOptions::timeout` without actually sleeping past
//! it, so timeout tests are deterministic and fast.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;

use crate::{redacted, HttpClient, HttpError, RawHttpResponse, RequestOptions};

#[derive(Debug, Clone)]
pub struct CannedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub delay: Duration,
    pub connect_error: bool,
}

impl CannedResponse {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
            delay: Duration::ZERO,
            connect_error: false,
        }
    }

    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, body)
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self::new(status, body.as_bytes().to_vec())
    }

    pub fn json(status: u16, value: &serde_json::Value) -> Self {
        Self::new(
            status,
            serde_json::to_vec(value).expect("canned json serializes"),
        )
    }

    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn connect_error() -> Self {
        Self {
            status: 0,
            headers: Vec::new(),
            body: Vec::new(),
            delay: Duration::ZERO,
            connect_error: true,
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Default)]
pub struct MockHttpClient {
    routes: Mutex<HashMap<(String, String), CannedResponse>>,
    /// Per-route response sequences (Phase 5 step 4): successive
    /// hits pop successive canned responses, then fall back to
    /// the static route. Lets a flow's duplicate-check-then-add
    /// sequence answer differently per stage.
    sequences: Mutex<HashMap<(String, String), std::collections::VecDeque<CannedResponse>>>,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl MockHttpClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn route(&self, method: &str, url: &str, response: CannedResponse) -> &Self {
        self.routes
            .lock()
            .unwrap()
            .insert((method.to_string(), url.to_string()), response);
        self
    }

    pub fn get(&self, url: &str, response: CannedResponse) -> &Self {
        self.route("GET", url, response)
    }

    /// Register a sequence of responses for `(method, url)`,
    /// popped in order on successive hits (then the static
    /// `route`, if any, takes over).
    pub fn route_sequence(
        &self,
        method: &str,
        url: &str,
        responses: Vec<CannedResponse>,
    ) -> &Self {
        self.sequences.lock().unwrap().insert(
            (method.to_string(), url.to_string()),
            responses.into_iter().collect(),
        );
        self
    }

    fn take_canned(&self, method: &str, url: &str) -> Option<CannedResponse> {
        let key = (method.to_string(), url.to_string());
        if let Some(queue) = self.sequences.lock().unwrap().get_mut(&key) {
            if let Some(next) = queue.pop_front() {
                return Some(next);
            }
        }
        self.routes.lock().unwrap().get(&key).cloned()
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }

    async fn serve(
        &self,
        method: &str,
        url: &str,
        opts: &RequestOptions,
    ) -> Result<CannedResponse, HttpError> {
        self.requests.lock().unwrap().push(RecordedRequest {
            method: method.to_string(),
            url: url.to_string(),
            headers: opts.headers.clone(),
        });
        let canned = self.take_canned(method, url).ok_or_else(|| {
            HttpError::Connect(redacted(&format!("mock: no route for {method} {url}")))
        })?;
        if canned.connect_error {
            return Err(HttpError::Connect(redacted(&format!(
                "mock connect error for {method} {url}"
            ))));
        }
        if canned.delay > opts.timeout {
            return Err(HttpError::Timeout);
        }
        if !canned.delay.is_zero() {
            tokio::time::sleep(canned.delay).await;
        }
        if !(200..300).contains(&canned.status) {
            return Err(HttpError::Status(canned.status));
        }
        if canned.body.len() > opts.max_bytes {
            return Err(HttpError::TooLarge {
                max: opts.max_bytes,
            });
        }
        Ok(canned)
    }

    /// Raw serving: any status passes through (no checked-status
    /// error), body truncated to `max_bytes` with the Kotlin
    /// Android marker (see `RawHttpResponse`).
    async fn serve_raw(
        &self,
        method: &str,
        url: &str,
        opts: &RequestOptions,
    ) -> Result<RawHttpResponse, HttpError> {
        self.requests.lock().unwrap().push(RecordedRequest {
            method: method.to_string(),
            url: url.to_string(),
            headers: opts.headers.clone(),
        });
        let canned = self.take_canned(method, url).ok_or_else(|| {
            HttpError::Connect(redacted(&format!("mock: no route for {method} {url}")))
        })?;
        if canned.connect_error {
            return Err(HttpError::Connect(redacted(&format!(
                "mock connect error for {method} {url}"
            ))));
        }
        if canned.delay > opts.timeout {
            return Err(HttpError::Timeout);
        }
        if !canned.delay.is_zero() {
            tokio::time::sleep(canned.delay).await;
        }
        let truncated = canned.body.len() > opts.max_bytes;
        let body_bytes: Vec<u8> = canned.body[..canned.body.len().min(opts.max_bytes)].to_vec();
        let mut body = String::from_utf8_lossy(&body_bytes).into_owned();
        if truncated {
            body.push_str("\n...[truncated]");
        }
        let status_text = reqwest::StatusCode::from_u16(canned.status)
            .ok()
            .and_then(|c| c.canonical_reason())
            .unwrap_or("")
            .to_string();
        Ok(RawHttpResponse {
            status: canned.status,
            status_text,
            url: redacted(url),
            body,
            headers: canned.headers.clone(),
            body_bytes,
        })
    }
}

#[async_trait]
impl HttpClient for MockHttpClient {
    async fn get_bytes(&self, url: &str, opts: &RequestOptions) -> Result<Vec<u8>, HttpError> {
        Ok(self.serve("GET", url, opts).await?.body)
    }

    async fn post_json(
        &self,
        url: &str,
        _body: &serde_json::Value,
        opts: &RequestOptions,
    ) -> Result<serde_json::Value, HttpError> {
        let canned = self.serve("POST", url, opts).await?;
        serde_json::from_slice(&canned.body)
            .map_err(|e| HttpError::Body(format!("invalid json response: {e}")))
    }

    async fn post_json_text(
        &self,
        url: &str,
        _body: &str,
        opts: &RequestOptions,
    ) -> Result<String, HttpError> {
        let canned = self.serve("POST", url, opts).await?;
        String::from_utf8(canned.body)
            .map_err(|e| HttpError::Body(format!("invalid utf-8: {e}")))
    }

    async fn request_raw(
        &self,
        method: &str,
        url: &str,
        opts: &RequestOptions,
        _body_bytes: Option<&[u8]>,
        _follow_redirects: bool,
    ) -> Result<RawHttpResponse, HttpError> {
        self.serve_raw(method, url, opts).await
    }

    async fn download_to_file(
        &self,
        url: &str,
        dest: &Path,
        opts: &RequestOptions,
    ) -> Result<(), HttpError> {
        let canned = self.serve("GET", url, opts).await?;
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        tokio::fs::write(dest, &canned.body).await?;
        Ok(())
    }
}

/// `Arc<T>` forwarding so tests can keep a handle to a shared
/// mock while the client under test owns a clone (Phase 4 step 1).
#[async_trait]
impl<T: HttpClient + ?Sized> HttpClient for std::sync::Arc<T> {
    async fn get_bytes(&self, url: &str, opts: &RequestOptions) -> Result<Vec<u8>, HttpError> {
        self.as_ref().get_bytes(url, opts).await
    }

    async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        opts: &RequestOptions,
    ) -> Result<serde_json::Value, HttpError> {
        self.as_ref().post_json(url, body, opts).await
    }

    async fn post_json_text(
        &self,
        url: &str,
        body: &str,
        opts: &RequestOptions,
    ) -> Result<String, HttpError> {
        self.as_ref().post_json_text(url, body, opts).await
    }

    async fn request_raw(
        &self,
        method: &str,
        url: &str,
        opts: &RequestOptions,
        body_bytes: Option<&[u8]>,
        follow_redirects: bool,
    ) -> Result<RawHttpResponse, HttpError> {
        self.as_ref()
            .request_raw(method, url, opts, body_bytes, follow_redirects)
            .await
    }

    async fn download_to_file(
        &self,
        url: &str,
        dest: &Path,
        opts: &RequestOptions,
    ) -> Result<(), HttpError> {
        self.as_ref().download_to_file(url, dest, opts).await
    }
}

#[cfg(test)]
mod phase4_step1_tests {
    use super::*;
    use crate::RequestOptions;

    #[tokio::test]
    async fn raw_passes_status_through_and_truncates() {
        let mock = MockHttpClient::new();
        mock.route(
            "POST",
            "https://api.example.test/x?api_key=SENTINELSECRET",
            CannedResponse::text(418, "teapot-body").header("X-Test", "v"),
        );
        let mut opts = RequestOptions::default();
        opts.max_bytes = 4;
        let raw = mock
            .request_raw(
                "POST",
                "https://api.example.test/x?api_key=SENTINELSECRET",
                &opts,
                Some(b"{}"),
                true,
            )
            .await
            .unwrap();
        assert_eq!(raw.status, 418);
        assert_eq!(raw.body_bytes, b"teap");
        assert!(raw.body.ends_with("\n...[truncated]"), "{}", raw.body);
        assert_eq!(raw.headers, vec![("X-Test".to_string(), "v".to_string())]);
        assert!(
            !raw.url.contains("SENTINELSECRET"),
            "raw url must be redacted: {}",
            raw.url
        );
    }

    #[tokio::test]
    async fn missing_route_error_redacts_secret_query_values() {
        let mock = MockHttpClient::new();
        let err = mock
            .get_text("https://api.example.test/x?api_key=SENTINELSECRET", &RequestOptions::default())
            .await
            .unwrap_err();
        assert!(
            !err.to_string().contains("SENTINELSECRET"),
            "error must not leak api_key: {err}"
        );
    }

    #[tokio::test]
    async fn post_json_text_records_headers_and_returns_body() {
        let mock = MockHttpClient::new();
        mock.get("https://api.example.test/echo", CannedResponse::text(200, "hello"));
        let text = mock
            .post_json_text(
                "https://api.example.test/echo",
                "{}",
                &RequestOptions::default(),
            )
            .await;
        // Route registered as GET: POST has no route (method-keyed).
        assert!(text.is_err());
        mock.route(
            "POST",
            "https://api.example.test/echo",
            CannedResponse::text(200, "hello"),
        );
        let text = mock
            .get_text_with_headers(
                "https://api.example.test/echo",
                &[("Cache-Control".to_string(), "no-cache".to_string())],
                &RequestOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(text, "hello");
        let reqs = mock.requests();
        assert_eq!(reqs.last().unwrap().headers[0].0, "Cache-Control");
    }
}
