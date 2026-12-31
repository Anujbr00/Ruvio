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

use ruvio_ffi::{ruvio_create, ruvio_destroy, ruvio_free_string, ruvio_invoke, ruvio_last_error, ruvio_version, RuvioHandle};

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
