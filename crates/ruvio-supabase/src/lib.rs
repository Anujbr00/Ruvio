//! Supabase client (Nubio backend), hand-rolled over `ruvio-net`.
//!
//! Replaces `io.github.jan.supabase` (supabase-kt 3.4.1) — there is no
//! official Rust Supabase SDK, so this crate implements the same wire
//! protocols the Kotlin app speaks:
//! - PostgREST: `POST /rest/v1/rpc/{fn}` and `/rest/v1/{table}` queries
//! - Edge Functions: `POST /functions/v1/{fn}`
//! - Storage: `/storage/v1/object/...` (+ public URLs)
//! - Realtime: Phoenix-channel WebSocket at `/realtime/v1/websocket`
//!
//! The backend itself is unchanged: Ruvio signs in with the existing Nubio
//! ID (email) + password against the official Nubio Supabase project (or a
//! user-configured custom server, full distribution only).

pub mod realtime;

use anyhow::{anyhow, bail, Result};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use ruvio_net::{post_json, HttpCore};

pub use realtime::{RealtimeClient, RealtimeMessage};

#[derive(Clone)]
pub struct SupabaseClient {
    http: HttpCore,
}

impl SupabaseClient {
    pub fn new(http: HttpCore) -> Self {
        Self { http }
    }

    pub fn http(&self) -> &HttpCore {
        &self.http
    }

    fn rest_base(&self) -> String {
        format!("{}/rest/v1", self.http.configuration().normalized_backend_url())
    }

    fn storage_base(&self) -> String {
        format!("{}/storage/v1", self.http.configuration().normalized_backend_url())
    }

    fn functions_base(&self) -> String {
        format!("{}/functions/v1", self.http.configuration().normalized_backend_url())
    }

    /// `postgrest.rpc(name, params)` — POST body is the named-args object.
    pub async fn rpc(&self, name: &str, params: Value) -> Result<Value> {
        let url = format!("{}/rpc/{}", self.rest_base(), name);
        let (status, value) = post_json::<Value>(&self.http, &url, &params)
            .await
            .map_err(|e| anyhow!("rpc {name} failed: {e}"))?;
        if !(200..300).contains(&status) {
            bail!("rpc {name} failed: HTTP {status}: {value}");
        }
        Ok(value)
    }

    pub async fn rpc_empty(&self, name: &str) -> Result<Value> {
        self.rpc(name, json!({})).await
    }

    pub async fn rpc_decode<T: DeserializeOwned>(&self, name: &str, params: Value) -> Result<T> {
        let value = self.rpc(name, params).await?;
        Ok(serde_json::from_value(value)?)
    }

    /// `postgrest.from(table).select { }` with a raw PostgREST query string
    /// (e.g. `select=*&order=created_at.desc&limit=50`).
    pub async fn select(&self, table: &str, query: &str) -> Result<Value> {
        let url = if query.is_empty() {
            format!("{}/{}", self.rest_base(), table)
        } else {
            format!("{}/{}?{}", self.rest_base(), table, query)
        };
        let (status, value) = ruvio_net::get_json::<Value>(&self.http, &url)
            .await
            .map_err(|e| anyhow!("select {table} failed: {e}"))?;
        if !(200..300).contains(&status) {
            bail!("select {table} failed: HTTP {status}: {value}");
        }
        Ok(value)
    }

    pub async fn select_decode<T: DeserializeOwned>(&self, table: &str, query: &str) -> Result<T> {
        let value = self.select(table, query).await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Insert/upsert via PostgREST (`Prefer: resolution=merge-duplicates`).
    pub async fn upsert(&self, table: &str, rows: Value) -> Result<Value> {
        let url = format!("{}/{}", self.rest_base(), table);
        self.http.set_access_token(self.http.access_token()); // no-op, keeps builder honest
        let (status, _headers, bytes) = self
            .http
            .send_bounded(
                self.http
                    .request(reqwest::Method::POST, &url)
                    .header("Prefer", "resolution=merge-duplicates,return=minimal")
                    .json(&rows),
            )
            .await
            .map_err(|e| anyhow!("upsert {table} failed: {e}"))?;
        if !(200..300).contains(&(status as i32)) {
            bail!("upsert {table} failed: HTTP {status}: {}", String::from_utf8_lossy(&bytes));
        }
        Ok(Value::Null)
    }

    /// Edge Function invocation (`functions.invoke(name, body)`).
    /// Returns the raw body bytes (Kotlin callers decode `bodyAsText()`).
    pub async fn function_invoke_bytes(&self, name: &str, body: Value) -> Result<Vec<u8>> {
        let url = format!("{}/{}", self.functions_base(), name);
        let (status, _headers, bytes) = self
            .http
            .send_bounded(self.http.request(reqwest::Method::POST, &url).json(&body))
            .await
            .map_err(|e| anyhow!("function {name} failed: {e}"))?;
        if !(200..300).contains(&(status as i32)) {
            bail!("function {name} failed: HTTP {status}: {}", String::from_utf8_lossy(&bytes));
        }
        Ok(bytes)
    }

    pub async fn function_invoke<T: DeserializeOwned>(&self, name: &str, body: Value) -> Result<T> {
        let bytes = self.function_invoke_bytes(name, body).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Public storage URL (Kotlin `storage.from(bucket).publicUrl(path)` +
    /// `avatarStorageUrl()` in ProfileModels.kt).
    pub fn storage_public_url(&self, bucket: &str, path: &str) -> String {
        format!("{}/object/public/{}/{}", self.storage_base(), bucket, path.trim_start_matches('/'))
    }

    /// Upload bytes to a bucket path (`POST /storage/v1/object/{bucket}/{path}`).
    pub async fn storage_upload(&self, bucket: &str, path: &str, bytes: Vec<u8>, content_type: &str) -> Result<()> {
        let url = format!("{}/object/{}/{}", self.storage_base(), bucket, path.trim_start_matches('/'));
        let (status, _headers, body) = self
            .http
            .send_bounded(
                self.http
                    .request(reqwest::Method::POST, &url)
                    .header("Content-Type", content_type)
                    .header("x-upsert", "true")
                    .body(bytes),
            )
            .await
            .map_err(|e| anyhow!("storage upload failed: {e}"))?;
        if !(200..300).contains(&(status as i32)) {
            bail!("storage upload failed: HTTP {status}: {}", String::from_utf8_lossy(&body));
        }
        Ok(())
    }

    /// Connect Realtime (Phoenix websocket). The Kotlin app uses a custom URL
    /// (`…/realtime/v1?nuvio_realtime=1`) with a 3s reconnect delay; the Rust
    /// client appends the standard Phoenix params (`apikey`, `vsn=2.0.0`).
    pub async fn realtime(&self) -> Result<RealtimeClient> {
        RealtimeClient::connect(self.http.clone()).await
    }
}

pub fn value_to<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}
