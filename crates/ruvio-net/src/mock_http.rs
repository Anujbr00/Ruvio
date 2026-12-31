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

use crate::{HttpClient, HttpError, RequestOptions};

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
        let canned = self
            .routes
            .lock()
            .unwrap()
            .get(&(method.to_string(), url.to_string()))
            .cloned()
            .ok_or_else(|| HttpError::Connect(format!("mock: no route for {method} {url}")))?;
        if canned.connect_error {
            return Err(HttpError::Connect(format!(
                "mock connect error for {method} {url}"
            )));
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
