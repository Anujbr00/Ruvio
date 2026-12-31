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
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::sync::Arc;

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
        other => Err(format!("unknown method: {other}")),
    }
}

// Keep the CStr import used on all targets (Destroy takes *mut c_void in
// some bindings during development).
#[allow(dead_code)]
fn _unused(_: *mut c_void) {}
