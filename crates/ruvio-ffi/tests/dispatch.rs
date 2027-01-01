//! UniFFI surface tests: exercise `RuvioHandle` exactly as the
//! generated Kotlin bindings do (constructor, sync invoke,
//! async invoke, typed errors). Scenario coverage mirrors the
//! former C-ABI suite; the null-pointer-only cases (null
//! handle/request, null destroy/free) have no typed-API
//! equivalent and were dropped with the C ABI. All handles
//! open with the default in-memory config, so tests are
//! hermetic (no disk, no network).

use std::future::Future;
use std::sync::Arc;

use serde_json::{json, Value};

use ruvio_ffi::{version, RuvioError, RuvioHandle};

fn create_ok() -> Arc<RuvioHandle> {
    RuvioHandle::new(String::new()).expect("ctor with default config")
}

fn invoke(handle: &RuvioHandle, request: Value) -> Value {
    let out = handle.invoke(request.to_string()).expect("invoke must succeed");
    serde_json::from_str(&out).expect("response json")
}

fn invoke_err(handle: &RuvioHandle, request: Value) -> RuvioError {
    handle.invoke(request.to_string()).unwrap_err()
}

#[test]
fn version_string() {
    let text = version();
    assert!(text.starts_with("ruvio-ffi/"), "unexpected version: {text}");
}

#[test]
fn ping_and_app_info() {
    let handle = create_ok();

    let pong = invoke(&handle, json!({"method": "ping"}));
    assert_eq!(pong["pong"], json!(true));
    assert_eq!(pong["ffi"], json!("ruvio-ffi/0.1"));
    assert!(pong["version"].as_str().is_some_and(|v| !v.is_empty()));

    let info = invoke(&handle, json!({"method": "app_info"}));
    assert_eq!(info["version"], pong["version"]);
    assert!(info["backend"].as_str().is_some());
    assert!(info["customServer"].is_boolean());
}

#[test]
fn health_ok() {
    let handle = create_ok();
    let health = invoke(&handle, json!({"method": "health"}));
    assert!(health.get("error").is_none(), "health errored: {health}");
    assert!(health["version"].as_str().is_some_and(|v| !v.is_empty()));
}

#[test]
fn auth_session_roundtrip() {
    let handle = create_ok();

    // Fresh app: no stored session.
    let loaded = invoke(&handle, json!({"method": "auth_load_session"}));
    assert_eq!(loaded, Value::Null);

    let session = json!({
        "access_token": "tok-a",
        "refresh_token": "tok-r",
        "expires_in": 3600,
        "user": null,
    });
    let saved = invoke(&handle, json!({"method": "auth_save_session", "params": session}));
    assert_eq!(saved["saved"], json!(true));

    let loaded = invoke(&handle, json!({"method": "auth_load_session"}));
    assert_eq!(loaded["access_token"], json!("tok-a"));
    assert_eq!(loaded["refresh_token"], json!("tok-r"));
    assert_eq!(loaded["token_type"], json!("bearer")); // serde default

    let cleared = invoke(&handle, json!({"method": "auth_clear_session"}));
    assert_eq!(cleared["cleared"], json!(true));

    let loaded = invoke(&handle, json!({"method": "auth_load_session"}));
    assert_eq!(loaded, Value::Null);
}

#[test]
fn auth_save_session_rejects_bad_params() {
    let handle = create_ok();
    let err = invoke_err(
        &handle,
        json!({"method": "auth_save_session", "params": {"nope": 1}}),
    );
    assert!(
        matches!(err, RuvioError::InvalidRequest(_)),
        "unexpected error variant: {err:?}"
    );
    assert!(
        err.to_string().contains("invalid session"),
        "unexpected error: {err}"
    );
}

#[test]
fn profiles_state_shape_on_fresh_app() {
    let handle = create_ok();
    let state = invoke(&handle, json!({"method": "profiles_state"}));
    assert_eq!(state["profiles"], json!([]));
    assert!(state["activeProfile"].is_null());
    assert_eq!(state["isLoaded"], json!(false));
    assert!(state["hasEverSelectedProfile"].is_boolean());
    assert!(state["rememberLastProfileEnabled"].is_boolean());
}

#[test]
fn unknown_and_missing_method_error() {
    let handle = create_ok();
    let err = invoke_err(&handle, json!({"method": "nope"}));
    assert!(
        matches!(&err, RuvioError::UnknownMethod(m) if m == "nope"),
        "unexpected error variant: {err:?}"
    );
    assert_eq!(err.to_string(), "unknown method: nope");

    let err = invoke_err(&handle, json!({}));
    assert!(
        matches!(err, RuvioError::UnknownMethod(_)),
        "unexpected error variant: {err:?}"
    );
    assert!(
        err.to_string().starts_with("unknown method"),
        "unexpected error: {err}"
    );
}

#[test]
fn create_with_empty_object_config() {
    let _handle = RuvioHandle::new("{}".to_string()).expect("ctor with {} config");
}

#[test]
fn invalid_config_json_is_typed_error() {
    match RuvioHandle::new("{not json".to_string()) {
        Ok(_) => panic!("bad config must fail to construct"),
        Err(e) => assert!(
            matches!(&e, RuvioError::InvalidConfig(m) if m.contains("invalid config JSON")),
            "unexpected error: {e:?}"
        ),
    }
}

#[test]
fn invalid_request_json_is_typed_error() {
    let handle = create_ok();
    let err = handle.invoke("{not json".to_string()).unwrap_err();
    assert!(
        matches!(&err, RuvioError::InvalidRequest(m) if m.contains("invalid request JSON")),
        "unexpected error: {err:?}"
    );
}

#[test]
fn concurrent_invokes_on_one_handle_are_serialized_safely() {
    let handle = create_ok();
    let mut threads = Vec::new();
    for _ in 0..4 {
        let shared = handle.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..25 {
                let response = invoke(&shared, json!({"method": "ping"}));
                assert_eq!(response["pong"], json!(true));
            }
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn manifest_parse_and_kv_round_trip() {
    let handle = create_ok();
    let manifest = r#"{"name":"Smoke","version":"1.0","scrapers":[{"id":"s1","name":"S One","version":"1","filename":"s.js"}]}"#;
    let parsed = invoke(
        &handle,
        json!({"method": "manifest_parse", "params": {"text": manifest}}),
    );
    assert_eq!(parsed["name"], json!("Smoke"));
    assert_eq!(parsed["scrapers"][0]["id"], json!("s1"));

    let err = invoke_err(
        &handle,
        json!({"method": "manifest_parse", "params": {"text": "{oops"}}),
    );
    assert!(
        matches!(err, RuvioError::Internal(_)),
        "unexpected error variant: {err:?}"
    );

    let stored = invoke(
        &handle,
        json!({"method": "kv_put", "params": {"key": "smoke_k", "value": "smoke_v"}}),
    );
    assert_eq!(stored["stored"], json!(true));
    let got = invoke(
        &handle,
        json!({"method": "kv_get", "params": {"key": "smoke_k"}}),
    );
    assert_eq!(got["value"], json!("smoke_v"));
    let missing = invoke(
        &handle,
        json!({"method": "kv_get", "params": {"key": "smoke_missing"}}),
    );
    assert_eq!(missing["value"], Value::Null);
}

#[test]
fn async_invoke_completes_and_drop_aborts_work() {
    let handle = create_ok();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("test runtime");

    // Completion path: result delivered, marker written.
    let out = rt
        .block_on(
            handle.invoke_async(r#"{"method":"smoke_delay","params":{"ms":30}}"#.to_string()),
        )
        .expect("async smoke_delay completes");
    let value: Value = serde_json::from_str(&out).expect("async response json");
    assert_eq!(value["delayed_ms"], json!(30));
    let marker = invoke(
        &handle,
        json!({"method": "kv_get", "params": {"key": "smoke_delay_done"}}),
    );
    assert_eq!(marker["value"], json!("30"));

    // Drop-abort path: one poll spawns the task on the handle
    // runtime; dropping the future fires the abort-on-drop
    // guard, so the delayed marker write never happens. (The
    // emulator smoke test proves the same for Kotlin coroutine
    // cancellation.)
    let mut fut = Box::pin(
        handle.invoke_async(r#"{"method":"smoke_delay","params":{"ms":400}}"#.to_string()),
    );
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(&waker);
    assert!(
        matches!(fut.as_mut().poll(&mut cx), std::task::Poll::Pending),
        "first poll must spawn and pend on the delay"
    );
    drop(fut);
    std::thread::sleep(std::time::Duration::from_millis(800));
    let marker = invoke(
        &handle,
        json!({"method": "kv_get", "params": {"key": "smoke_delay_done"}}),
    );
    assert_eq!(
        marker["value"],
        json!("30"),
        "aborted work must not write its marker"
    );

    // Handle still healthy afterwards.
    let out = rt
        .block_on(
            handle.invoke_async(r#"{"method":"smoke_delay","params":{"ms":10}}"#.to_string()),
        )
        .expect("async invoke after abort");
    let value: Value = serde_json::from_str(&out).expect("async response json");
    assert_eq!(value["delayed_ms"], json!(10));
}
