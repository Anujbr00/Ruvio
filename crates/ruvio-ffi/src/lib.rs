//! C ABI for the Ruvio Rust backend.
//!
//! Ownership rules:
//! - Strings returned by `ruvio_invoke` are owned by the caller and must be
//!   released with `ruvio_free_string`.
//! - `ruvio_last_error` returns a thread-local buffer valid until the next
//!   FFI call on the same thread; copy it if you need it longer.
//! - `ruvio_create` builds a tokio runtime and opens the app; `ruvio_invoke`
//!   blocks the calling (foreign) thread via that runtime. Callers must not
//!   invoke from inside the runtime. One handle per thread-pool is fine.
//!
//! Dispatch protocol: request JSON `{"method": "...", "params": {...}?}`;
//! response is the method payload as JSON, or `{"error": "..."}` on failure.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use ruvio_app::{AppConfig, RuvioApp};

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::new("").unwrap());
}

fn set_error(message: &str) {
    LAST_ERROR.with(|cell| {
        *cell.borrow_mut() = CString::new(message).unwrap_or_else(|_| CString::new("error").unwrap());
    });
}

/// Opaque handle: runtime + opened app.
pub struct RuvioHandle {
    runtime: tokio::runtime::Runtime,
    app: Arc<RuvioApp>,
    /// Serializes `ruvio_invoke` calls: foreign threads may share one
    /// handle concurrently, but dispatches run one at a time (a
    /// multi-thread runtime must not be `block_on`-ed concurrently by
    /// several foreign threads, and per-handle serialization keeps the
    /// request/response lifecycle simple for embedders).
    invoke_lock: std::sync::Mutex<()>,
    /// Async request ids (`ruvio_invoke_async`); starts at 1 so
    /// 0 stays reserved for "failed to start".
    next_request_id: AtomicU64,
    /// In-flight async requests (id -> abort handle) for
    /// `ruvio_cancel`. Entries are removed on completion.
    in_flight: Arc<Mutex<HashMap<u64, tokio::task::AbortHandle>>>,
}

fn read_cstr(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok().map(|s| s.to_string())
}

fn into_raw_string(text: String) -> *mut c_char {
    CString::new(text).unwrap_or_else(|_| CString::new("{}").unwrap()).into_raw()
}

/// Create a handle from a JSON [`AppConfig`] (`null`/empty = defaults).
/// Returns null on failure; see `ruvio_last_error`.
#[no_mangle]
pub extern "C" fn ruvio_create(config_json: *const c_char) -> *mut RuvioHandle {
    let config: AppConfig = match read_cstr(config_json) {
        Some(text) if !text.trim().is_empty() => match serde_json::from_str(&text) {
            Ok(c) => c,
            Err(e) => {
                set_error(&format!("invalid config JSON: {e}"));
                return std::ptr::null_mut();
            }
        },
        _ => AppConfig::default(),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            set_error(&format!("runtime build failed: {e}"));
            return std::ptr::null_mut();
        }
    };
    let app = match runtime.block_on(RuvioApp::open(config)) {
        Ok(app) => Arc::new(app),
        Err(e) => {
            set_error(&format!("app open failed: {e:#}"));
            return std::ptr::null_mut();
        }
    };
    Box::into_raw(Box::new(RuvioHandle {
        runtime,
        app,
        invoke_lock: std::sync::Mutex::new(()),
        next_request_id: AtomicU64::new(1),
        in_flight: Arc::new(Mutex::new(HashMap::new())),
    }))
}

/// Destroy a handle created by `ruvio_create`.
#[no_mangle]
pub extern "C" fn ruvio_destroy(handle: *mut RuvioHandle) {
    if handle.is_null() {
        return;
    }
    unsafe {
        let boxed = Box::from_raw(handle);
        drop(boxed);
    }
}

/// Free a string returned by `ruvio_invoke`.
#[no_mangle]
pub extern "C" fn ruvio_free_string(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let _ = CString::from_raw(ptr);
    }
}

/// Thread-local last error message (empty when none).
#[no_mangle]
pub extern "C" fn ruvio_last_error() -> *const c_char {
    LAST_ERROR.with(|cell| cell.borrow().as_ptr())
}

/// Backend version string (static).
#[no_mangle]
pub extern "C" fn ruvio_version() -> *const c_char {
    static VERSION: &[u8] = b"ruvio-ffi/0.1\0";
    VERSION.as_ptr() as *const c_char
}

/// Invoke a method. Returns a JSON string to free with `ruvio_free_string`,
/// or null if the handle/request was unusable (see `ruvio_last_error`).
#[no_mangle]
pub extern "C" fn ruvio_invoke(handle: *mut RuvioHandle, request_json: *const c_char) -> *mut c_char {
    if handle.is_null() {
        set_error("null handle");
        return std::ptr::null_mut();
    }
    let Some(text) = read_cstr(request_json) else {
        set_error("null request");
        return std::ptr::null_mut();
    };
    let request: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            set_error(&format!("invalid request JSON: {e}"));
            return std::ptr::null_mut();
        }
    };
    let handle_ref = unsafe { &*handle };
    // One in-flight dispatch per handle (poison-tolerant: a panicked
    // earlier dispatch must not wedge the handle forever).
    let _guard = handle_ref
        .invoke_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = handle_ref.runtime.block_on(dispatch(handle_ref.app.clone(), &request));
    let payload = match result {
        Ok(value) => value,
        Err(message) => json!({ "error": message }),
    };
    into_raw_string(payload.to_string())
}

/// Send ferry for the async userdata pointer: raw pointers are
/// not Send, but the caller guarantees the pointee stays valid
/// until completion/cancel (see `ruvio_invoke_async`).
struct AsyncUserdata(*mut c_void);
unsafe impl Send for AsyncUserdata {}

/// Completion callback for `ruvio_invoke_async`: invoked on a
/// runtime thread once dispatch finishes, with the same JSON
/// payload `ruvio_invoke` would return. `response` is borrowed
/// only for the call — copy it before returning.
pub type RuvioAsyncCallback = extern "C" fn(*mut c_void, *const c_char);

/// Start an async dispatch on the handle's runtime and return
/// its request id (> 0); 0 means the call could not start (see
/// `ruvio_last_error`). The callback fires exactly once on
/// completion unless the request is cancelled first.
/// `userdata` must stay valid until the callback fires or a
/// successful `ruvio_cancel`. Async dispatches do not take the
/// synchronous invoke lock and may run concurrently with it
/// and with each other.
#[no_mangle]
pub extern "C" fn ruvio_invoke_async(
    handle: *mut RuvioHandle,
    request_json: *const c_char,
    callback: Option<RuvioAsyncCallback>,
    userdata: *mut c_void,
) -> u64 {
    if handle.is_null() {
        set_error("null handle");
        return 0;
    }
    let Some(cb) = callback else {
        set_error("null callback");
        return 0;
    };
    let Some(text) = read_cstr(request_json) else {
        set_error("null request");
        return 0;
    };
    let request: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            set_error(&format!("invalid request JSON: {e}"));
            return 0;
        }
    };
    let handle_ref = unsafe { &*handle };
    let id = handle_ref.next_request_id.fetch_add(1, Ordering::SeqCst);
    let app = handle_ref.app.clone();
    let in_flight = handle_ref.in_flight.clone();
    let userdata = AsyncUserdata(userdata);
    let join = handle_ref.runtime.spawn(async move {
        let result = dispatch(app, &request).await;
        let payload = match result {
            Ok(value) => value,
            Err(message) => json!({ "error": message }),
        };
        in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
        let c_text = CString::new(payload.to_string()).unwrap_or_default();
        cb(userdata.0, c_text.as_ptr());
    });
    handle_ref
        .in_flight
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id, join.abort_handle());
    id
}

/// Cancel a pending async request. Returns 1 if the request was
/// in flight and has been aborted (its callback will not fire,
/// unless it was already entered), 0 if the id is unknown or
/// already completed.
#[no_mangle]
pub extern "C" fn ruvio_cancel(handle: *mut RuvioHandle, request_id: u64) -> i32 {
    if handle.is_null() {
        return 0;
    }
    let handle_ref = unsafe { &*handle };
    let abort = handle_ref
        .in_flight
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&request_id);
    match abort {
        Some(abort_handle) => {
            abort_handle.abort();
            1
        }
        None => 0,
    }
}

async fn dispatch(app: Arc<RuvioApp>, request: &Value) -> Result<Value, String> {
    let method = request.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "ping" => Ok(json!({
            "pong": true,
            "version": app.app_version,
            "ffi": "ruvio-ffi/0.1",
        })),
        "app_info" => Ok(app.info_json()),
        "health" => app.health().await.map_err(|e| format!("{e:#}")),
        "auth_load_session" => {
            let session = app.auth_storage.load_session().await;
            Ok(serde_json::to_value(session).unwrap_or(Value::Null))
        }
        "auth_save_session" => {
            let session: ruvio_auth::Session = serde_json::from_value(params)
                .map_err(|e| format!("invalid session: {e}"))?;
            app.auth_storage
                .save_session(&session)
                .await
                .map_err(|e| format!("{e:#}"))?;
            Ok(json!({ "saved": true }))
        }
        "auth_clear_session" => {
            app.auth_storage
                .clear_session()
                .await
                .map_err(|e| format!("{e:#}"))?;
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
                .ok_or("manifest_parse requires params.text (string)")?;
            let manifest = ruvio_plugins::manifest::parse_manifest(text)
                .map_err(|e| format!("{e:#}"))?;
            Ok(serde_json::to_value(manifest).unwrap_or(Value::Null))
        }
        "kv_put" => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .ok_or("kv_put requires params.key (string)")?;
            let value = params
                .get("value")
                .and_then(Value::as_str)
                .ok_or("kv_put requires params.value (string)")?;
            app.store
                .put(key, value)
                .await
                .map_err(|e| format!("{e:#}"))?;
            Ok(json!({ "stored": true }))
        }
        "kv_get" => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .ok_or("kv_get requires params.key (string)")?;
            let value = app
                .store
                .get(key)
                .await
                .map_err(|e| format!("{e:#}"))?;
            Ok(json!({ "value": value }))
        }
        "smoke_delay" => {
            // Diagnostics/smoke: genuinely awaits, so embedders
            // can exercise async completion and cancellation.
            let ms = params
                .get("ms")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(120_000);
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            Ok(json!({ "delayed_ms": ms }))
        }
        other => Err(format!("unknown method: {other}")),
    }
}

// Keep the CStr import used on all targets (Destroy takes *mut c_void in
// some bindings during development).
#[allow(dead_code)]
fn _unused(_: *mut c_void) {}
