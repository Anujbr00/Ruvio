//! UniFFI surface for the Ruvio Rust backend (generated Kotlin
//! bindings for Android; the app does not call Rust yet — the
//! on-device smoke test is the only consumer).
//!
//! - `RuvioHandle` (UniFFI object): owns a tokio runtime + the
//!   opened app. `invoke` is synchronous and serialized per
//!   handle; `invoke_async` spawns the dispatch on the handle
//!   runtime and awaits it (dropping the future aborts the
//!   task via an abort-on-drop guard).
//! - All failures map to the one typed `RuvioError` enum.
//! - Dispatch protocol: request JSON `{\"method\": \"...\", \"params\": {...}?}`;
//!   success returns the method payload as a JSON string.
//!
//! The legacy hand-written C ABI + JNA surface was deleted
//! after the UniFFI smoke test passed on an emulator.

use std::sync::Arc;

use serde_json::{json, Value};

use ruvio_app::{AppConfig, RuvioApp};

uniffi::setup_scaffolding!();

/// The one typed error enum for the UniFFI surface. Every failure
/// path (config, envelope, dispatch) maps here. Messages are
/// internal diagnostics only: they must never contain request
/// URLs, bodies, or secrets (standing rule). Display text is the
/// scrubbed diagnostic message surfaced to foreign callers.
#[derive(Debug, uniffi::Error)]
pub enum RuvioError {
    InvalidConfig(String),
    InvalidRequest(String),
    UnknownMethod(String),
    Internal(String),
    Cancelled,
}

impl std::fmt::Display for RuvioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RuvioError::InvalidConfig(m) => write!(f, "{m}"),
            RuvioError::InvalidRequest(m) => write!(f, "{m}"),
            RuvioError::UnknownMethod(m) => write!(f, "unknown method: {m}"),
            RuvioError::Internal(m) => write!(f, "{m}"),
            RuvioError::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for RuvioError {}

/// Abort-on-drop guard around a spawned dispatch task: when the
/// UniFFI future is dropped (foreign coroutine cancellation
/// freeing the RustFuture), the task is aborted. Proven on the
/// emulator (smoke-test cancellation probe): cancelling the
/// Kotlin coroutine stops the Rust work promptly, so no
/// explicit `cancel(id)` channel is needed. Residual upstream
/// caveat tracked as BL-8 (uniffi-rs#3009).
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Opaque handle: runtime + opened app.
#[derive(uniffi::Object)]
pub struct RuvioHandle {
    runtime: tokio::runtime::Runtime,
    app: Arc<RuvioApp>,
    /// Serializes synchronous `invoke` calls: foreign threads may share one
    /// handle concurrently, but dispatches run one at a time (a
    /// multi-thread runtime must not be `block_on`-ed concurrently by
    /// several foreign threads, and per-handle serialization keeps the
    /// request/response lifecycle simple for embedders).
    invoke_lock: std::sync::Mutex<()>,
}

fn parse_config(config_json: Option<String>) -> Result<AppConfig, RuvioError> {
    match config_json {
        Some(text) if !text.trim().is_empty() => serde_json::from_str(&text)
            .map_err(|e| RuvioError::InvalidConfig(format!("invalid config JSON: {e}"))),
        _ => Ok(AppConfig::default()),
    }
}

fn open_handle(config: AppConfig) -> Result<RuvioHandle, RuvioError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| RuvioError::Internal(format!("runtime build failed: {e}")))?;
    let app = runtime
        .block_on(RuvioApp::open(config))
        .map_err(|e| RuvioError::Internal(format!("app open failed: {e:#}")))?;
    Ok(RuvioHandle {
        runtime,
        app: Arc::new(app),
        invoke_lock: std::sync::Mutex::new(()),
    })
}

/// Backend version string.
#[uniffi::export]
pub fn version() -> String {
    "ruvio-ffi/0.1".to_string()
}

#[uniffi::export]
impl RuvioHandle {
    #[uniffi::constructor]
    pub fn new(config_json: String) -> Result<Arc<Self>, RuvioError> {
        Ok(Arc::new(open_handle(parse_config(Some(config_json))?)?))
    }

    pub fn invoke(&self, request_json: String) -> Result<String, RuvioError> {
        let request: Value = serde_json::from_str(&request_json)
            .map_err(|e| RuvioError::InvalidRequest(format!("invalid request JSON: {e}")))?;
        // Serialized per handle (see struct doc).
        let _guard = self
            .invoke_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let value = self.runtime.block_on(dispatch(self.app.clone(), &request))?;
        Ok(value.to_string())
    }

    pub async fn invoke_async(&self, request_json: String) -> Result<String, RuvioError> {
        let request: Value = serde_json::from_str(&request_json)
            .map_err(|e| RuvioError::InvalidRequest(format!("invalid request JSON: {e}")))?;
        // Spawn onto the handle-owned runtime; never block the
        // polling thread. The abort-on-drop guard lives across
        // the await: dropping this future aborts the task.
        let app = self.app.clone();
        let task = self
            .runtime
            .spawn(async move { dispatch(app, &request).await });
        let _guard = AbortOnDrop(task.abort_handle());
        let joined = task.await;
        drop(_guard);
        match joined {
            Ok(Ok(value)) => Ok(value.to_string()),
            Ok(Err(e)) => Err(e),
            Err(e) if e.is_cancelled() => Err(RuvioError::Cancelled),
            Err(e) => Err(RuvioError::Internal(format!("dispatch task failed: {e}"))),
        }
    }
}

async fn dispatch(app: Arc<RuvioApp>, request: &Value) -> Result<Value, RuvioError> {
    let method = request.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "ping" => Ok(json!({
            "pong": true,
            "version": app.app_version,
            "ffi": "ruvio-ffi/0.1",
        })),
        "app_info" => Ok(app.info_json()),
        "health" => app
            .health()
            .await
            .map_err(|e| RuvioError::Internal(format!("{e:#}"))),
        "auth_load_session" => {
            let session = app.auth_storage.load_session().await;
            Ok(serde_json::to_value(session).unwrap_or(Value::Null))
        }
        "auth_save_session" => {
            let session: ruvio_auth::Session = serde_json::from_value(params)
                .map_err(|e| RuvioError::InvalidRequest(format!("invalid session: {e}")))?;
            app.auth_storage
                .save_session(&session)
                .await
                .map_err(|e| RuvioError::Internal(format!("{e:#}")))?;
            Ok(json!({ "saved": true }))
        }
        "auth_clear_session" => {
            app.auth_storage
                .clear_session()
                .await
                .map_err(|e| RuvioError::Internal(format!("{e:#}")))?;
            Ok(json!({ "cleared": true }))
        }
        "profiles_state" => {
            let state = app.profiles.state();
            Ok(json!({
                "profiles": serde_json::to_value(&state.profiles).unwrap_or(Value::Null),
                "activeProfile": serde_json::to_value(&state.active_profile).unwrap_or(Value::Null),
                "isLoaded": state.is_loaded,
                "hasEverSelectedProfile": state.has_ever_selected_profile,
                "rememberLastProfileEnabled": state.remember_last_profile_enabled,
            }))
        }
        "manifest_parse" => {
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RuvioError::InvalidRequest(
                        "manifest_parse requires params.text (string)".to_string(),
                    )
                })?;
            let manifest = ruvio_plugins::manifest::parse_manifest(text)
                .map_err(|e| RuvioError::Internal(format!("{e:#}")))?;
            Ok(serde_json::to_value(manifest).unwrap_or(Value::Null))
        }
        "kv_put" => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RuvioError::InvalidRequest("kv_put requires params.key (string)".to_string())
                })?;
            let value = params
                .get("value")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RuvioError::InvalidRequest("kv_put requires params.value (string)".to_string())
                })?;
            app.store
                .put(key, value)
                .await
                .map_err(|e| RuvioError::Internal(format!("{e:#}")))?;
            Ok(json!({ "stored": true }))
        }
        "kv_get" => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RuvioError::InvalidRequest("kv_get requires params.key (string)".to_string())
                })?;
            let value = app
                .store
                .get(key)
                .await
                .map_err(|e| RuvioError::Internal(format!("{e:#}")))?;
            Ok(json!({ "value": value }))
        }
        "smoke_delay" => {
            // Diagnostics/smoke: genuinely awaits, so embedders
            // can exercise async completion and cancellation.
            // On completion it records a marker in kv (used by the
            // on-device cancellation probe to prove aborted work
            // never reaches the write); aborted delays never do.
            let ms = params
                .get("ms")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(120_000);
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            app.store
                .put("smoke_delay_done", &ms.to_string())
                .await
                .map_err(|e| RuvioError::Internal(format!("{e:#}")))?;
            Ok(json!({ "delayed_ms": ms }))
        }
        other => Err(RuvioError::UnknownMethod(other.to_string())),
    }
}
