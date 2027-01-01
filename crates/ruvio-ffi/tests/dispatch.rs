//! Phase-1 C ABI tests: exercise `ruvio_create` / `ruvio_invoke` /
//! `ruvio_destroy` exactly as a foreign embedder would (raw pointers,
//! JSON strings, caller-freed return strings). All handles open with
//! the default in-memory config, so tests are hermetic (no disk, no
//! network).

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::sync::Arc;

use serde_json::{json, Value};

use ruvio_ffi::{ruvio_cancel, ruvio_create, ruvio_destroy, ruvio_free_string, ruvio_invoke, ruvio_invoke_async, ruvio_last_error, ruvio_version, RuvioHandle};

/// Owning handle wrapper; destroys on drop.
struct Handle(*mut RuvioHandle);

impl Drop for Handle {
    fn drop(&mut self) {
        ruvio_destroy(self.0);
    }
}

/// Handle shared across threads for the concurrency test. Safety: the
/// ABI serializes dispatches per handle, so concurrent invokes are safe.
struct SharedHandle(*mut RuvioHandle);
unsafe impl Send for SharedHandle {}
unsafe impl Sync for SharedHandle {}

fn create(config: Option<&str>) -> *mut RuvioHandle {
    match config {
        Some(text) => {
            let c = CString::new(text).unwrap();
            ruvio_create(c.as_ptr())
        }
        None => ruvio_create(ptr::null()),
    }
}

fn last_error() -> String {
    unsafe { CStr::from_ptr(ruvio_last_error()) }
        .to_str()
        .unwrap_or("")
        .to_string()
}

/// Invoke with a raw request string; returns the parsed response, or
/// None when the ABI returns null (error path; see `last_error`).
fn invoke_raw(handle: *mut RuvioHandle, request: &str) -> Option<Value> {
    let c = CString::new(request).unwrap();
    let ptr = ruvio_invoke(handle, c.as_ptr());
    if ptr.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
    ruvio_free_string(ptr);
    Some(serde_json::from_str(&text).unwrap())
}

fn invoke(handle: *mut RuvioHandle, request: Value) -> Value {
    invoke_raw(handle, &request.to_string()).expect("invoke returned null")
}

fn create_ok() -> Handle {
    let handle = create(None);
    assert!(!handle.is_null(), "ruvio_create(null) failed: {}", last_error());
    Handle(handle)
}

#[test]
fn version_string() {
    let text = unsafe { CStr::from_ptr(ruvio_version()) }
        .to_str()
        .unwrap()
        .to_string();
    assert!(text.starts_with("ruvio-ffi/"), "unexpected version: {text}");
}

#[test]
fn ping_and_app_info() {
    let handle = create_ok();

    let pong = invoke(handle.0, json!({"method": "ping"}));
    assert_eq!(pong["pong"], json!(true));
    assert_eq!(pong["ffi"], json!("ruvio-ffi/0.1"));
    assert!(pong["version"].as_str().is_some_and(|v| !v.is_empty()));

    let info = invoke(handle.0, json!({"method": "app_info"}));
    assert_eq!(info["version"], pong["version"]);
    assert!(info["backend"].as_str().is_some());
    assert!(info["customServer"].is_boolean());
}

#[test]
fn health_ok() {
    let handle = create_ok();
    let health = invoke(handle.0, json!({"method": "health"}));
    assert!(health.get("error").is_none(), "health errored: {health}");
    assert!(health["version"].as_str().is_some_and(|v| !v.is_empty()));
}

#[test]
fn auth_session_roundtrip() {
    let handle = create_ok();

    // Fresh app: no stored session.
    let loaded = invoke(handle.0, json!({"method": "auth_load_session"}));
    assert_eq!(loaded, Value::Null);

    let session = json!({
        "access_token": "tok-a",
        "refresh_token": "tok-r",
        "expires_in": 3600,
        "user": null,
    });
    let saved = invoke(handle.0, json!({"method": "auth_save_session", "params": session}));
    assert_eq!(saved["saved"], json!(true));

    let loaded = invoke(handle.0, json!({"method": "auth_load_session"}));
    assert_eq!(loaded["access_token"], json!("tok-a"));
    assert_eq!(loaded["refresh_token"], json!("tok-r"));
    assert_eq!(loaded["token_type"], json!("bearer")); // serde default

    let cleared = invoke(handle.0, json!({"method": "auth_clear_session"}));
    assert_eq!(cleared["cleared"], json!(true));

    let loaded = invoke(handle.0, json!({"method": "auth_load_session"}));
    assert_eq!(loaded, Value::Null);
}

#[test]
fn auth_save_session_rejects_bad_params() {
    let handle = create_ok();
    let response = invoke(
        handle.0,
        json!({"method": "auth_save_session", "params": {"nope": 1}}),
    );
    let error = response["error"].as_str().unwrap_or("");
    assert!(error.contains("invalid session"), "unexpected error: {error}");
}

#[test]
fn profiles_state_shape_on_fresh_app() {
    let handle = create_ok();
    let state = invoke(handle.0, json!({"method": "profiles_state"}));
    assert_eq!(state["profiles"], json!([]));
    assert!(state["activeProfile"].is_null());
    assert_eq!(state["isLoaded"], json!(false));
    assert!(state["hasEverSelectedProfile"].is_boolean());
    assert!(state["rememberLastProfileEnabled"].is_boolean());
}

#[test]
fn unknown_and_missing_method_error() {
    let handle = create_ok();
    let response = invoke(handle.0, json!({"method": "nope"}));
    assert_eq!(response["error"], json!("unknown method: nope"));

    let response = invoke(handle.0, json!({}));
    let error = response["error"].as_str().unwrap_or("");
    assert!(error.starts_with("unknown method"), "unexpected error: {error}");
}

#[test]
fn create_with_empty_object_config() {
    let handle = create(Some("{}"));
    assert!(!handle.is_null(), "ruvio_create({{}}) failed: {}", last_error());
    ruvio_destroy(handle);
}

#[test]
fn invalid_config_json_returns_null_and_sets_error() {
    let handle = create(Some("{not json"));
    assert!(handle.is_null());
    assert!(
        last_error().contains("invalid config JSON"),
        "unexpected last_error: {}",
        last_error()
    );
}

#[test]
fn invoke_error_paths_return_null_with_last_error() {
    // Null handle.
    let request = CString::new(r#"{"method":"ping"}"#).unwrap();
    let ptr = ruvio_invoke(ptr::null_mut(), request.as_ptr());
    assert!(ptr.is_null());
    assert_eq!(last_error(), "null handle");

    let handle = create_ok();

    // Invalid request JSON.
    assert!(invoke_raw(handle.0, "{not json").is_none());
    assert!(
        last_error().contains("invalid request JSON"),
        "unexpected last_error: {}",
        last_error()
    );

    // Null request.
    let ptr = ruvio_invoke(handle.0, ptr::null::<c_char>());
    assert!(ptr.is_null());
    assert_eq!(last_error(), "null request");
}

#[test]
fn null_destroy_and_free_are_no_ops() {
    ruvio_destroy(ptr::null_mut());
    ruvio_free_string(ptr::null_mut());
}

#[test]
fn concurrent_invokes_on_one_handle_are_serialized_safely() {
    let created = create_ok();
    let raw = created.0;
    std::mem::forget(created); // destroyed manually below, after threads join
    let handle = Arc::new(SharedHandle(raw));
    let mut threads = Vec::new();
    for _ in 0..4 {
        let shared = handle.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..25 {
                let response = invoke(shared.0, json!({"method": "ping"}));
                assert_eq!(response["pong"], json!(true));
            }
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
    ruvio_destroy(handle.0);
}

// --- Phase-5 step-3 smoke surface: manifest_parse / kv / async ---

#[test]
fn manifest_parse_and_kv_round_trip() {
    let handle = create_ok();
    let manifest = r#"{"name":"Smoke","version":"1.0","scrapers":[{"id":"s1","name":"S One","version":"1","filename":"s.js"}]}"#;
    let parsed = invoke(
        handle.0,
        json!({"method": "manifest_parse", "params": {"text": manifest}}),
    );
    assert_eq!(parsed["name"], json!("Smoke"));
    assert_eq!(parsed["scrapers"][0]["id"], json!("s1"));

    let bad = invoke(
        handle.0,
        json!({"method": "manifest_parse", "params": {"text": "{oops"}}),
    );
    assert!(bad["error"].as_str().is_some(), "{bad}");

    let stored = invoke(
        handle.0,
        json!({"method": "kv_put", "params": {"key": "smoke_k", "value": "smoke_v"}}),
    );
    assert_eq!(stored["stored"], json!(true));
    let got = invoke(
        handle.0,
        json!({"method": "kv_get", "params": {"key": "smoke_k"}}),
    );
    assert_eq!(got["value"], json!("smoke_v"));
    let missing = invoke(
        handle.0,
        json!({"method": "kv_get", "params": {"key": "smoke_missing"}}),
    );
    assert_eq!(missing["value"], Value::Null);
}

struct AsyncSlot {
    text: std::sync::Mutex<Option<String>>,
}

extern "C" fn async_cb(userdata: *mut std::ffi::c_void, response: *const c_char) {
    let slot = unsafe { &*(userdata as *const AsyncSlot) };
    let text = if response.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(response) }.to_str().unwrap_or("").to_string()
    };
    *slot.text.lock().unwrap() = Some(text);
}

fn leak_slot() -> (*mut std::ffi::c_void, Arc<AsyncSlot>) {
    let arc = Arc::new(AsyncSlot {
        text: std::sync::Mutex::new(None),
    });
    let ptr = Arc::into_raw(arc.clone()) as *mut std::ffi::c_void;
    (ptr, arc)
}

fn wait_for_slot(slot: &Arc<AsyncSlot>, timeout: std::time::Duration) -> Option<String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(text) = slot.text.lock().unwrap().clone() {
            return Some(text);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn async_invoke_completes_and_cancel_suppresses_callback() {
    let handle = create_ok();

    // Completion path.
    let (ptr, slot) = leak_slot();
    let req = CString::new(r#"{"method":"smoke_delay","params":{"ms":30}}"#).unwrap();
    let id = ruvio_invoke_async(handle.0, req.as_ptr(), Some(async_cb), ptr);
    assert!(id > 0, "async invoke must return a request id");
    let text = wait_for_slot(&slot, std::time::Duration::from_secs(5))
        .expect("async callback must fire");
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["delayed_ms"], json!(30));
    assert_eq!(ruvio_cancel(handle.0, id), 0, "completed id is no longer pending");
    unsafe { drop(Arc::from_raw(ptr as *const AsyncSlot)); }

    // Cancellation path: callback never fires.
    let (ptr, slot) = leak_slot();
    let req = CString::new(r#"{"method":"smoke_delay","params":{"ms":5000}}"#).unwrap();
    let id = ruvio_invoke_async(handle.0, req.as_ptr(), Some(async_cb), ptr);
    assert!(id > 0);
    assert_eq!(ruvio_cancel(handle.0, id), 1, "pending id must cancel");
    assert_eq!(ruvio_cancel(handle.0, id), 0, "second cancel finds nothing");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(slot.text.lock().unwrap().is_none(), "cancelled callback must not fire");
    unsafe { drop(Arc::from_raw(ptr as *const AsyncSlot)); }

    // Bad starts return 0 with last_error set.
    let req = CString::new(r#"{"method":"ping"}"#).unwrap();
    assert_eq!(ruvio_invoke_async(handle.0, req.as_ptr(), None, ptr::null_mut()), 0);
    assert!(!last_error().is_empty());
}

#[test]
fn uniffi_surface_invoke_and_async() {
    // Typed-error UniFFI surface over the same dispatch core.
    let handle = ruvio_ffi::RuvioHandle::new(String::new()).expect("uniffi ctor (defaults)");
    let out = handle.invoke(r#"{"method":"ping"}"#.to_string()).expect("ping invoke");
    let v: Value = serde_json::from_str(&out).expect("ping json");
    assert_eq!(v["pong"], json!(true));
    // Dispatch failures map to the one error enum, text preserved.
    let err = handle.invoke(r#"{"method":"nope"}"#.to_string()).unwrap_err();
    assert_eq!(err.to_string(), "unknown method: nope");
    let err = handle.invoke("not json".to_string()).unwrap_err();
    assert!(err.to_string().contains("invalid request JSON"), "unexpected: {err}");
    // Async completion runs on the handle runtime.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let out = rt
        .block_on(handle.invoke_async(
            r#"{"method":"smoke_delay","params":{"ms":10}}"#.to_string(),
        ))
        .expect("async smoke_delay");
    let v: Value = serde_json::from_str(&out).expect("async json");
    assert_eq!(v["delayed_ms"], json!(10));
    // smoke_delay completion marker reached kv.
    let out = handle
        .invoke(r#"{"method":"kv_get","params":{"key":"smoke_delay_done"}}"#.to_string())
        .expect("kv_get marker");
    let v: Value = serde_json::from_str(&out).expect("marker json");
    assert_eq!(v["value"], json!("10"));
}
