//! Lossless round-trip (blocking item 1): import → restart (stores
//! dropped and reopened) → read through the normal `KeyValueStore`
//! API via `RehydratingStore` → values equal the originals, while the
//! raw kv layer holds only markers (no secret material).

mod common;

use std::sync::Arc;

use ruvio_storage::{
    import_legacy_dir, FileSecureStore, KeyValueStore, RehydratingStore, SecureStore,
    SqliteStore,
};

use common::TempDir;

const NESTED_DOC: &str = r#"{"theme": "dark", "api_key": "NESTEDKEY", "server": {"url": "https://h/x?token=UTOK&mode=full", "password": "pw123"}, "nested_list": [{"token": "LT"}, {"label": "ok"}]}"#;
const ENDPOINT: &str = "https://user:s3cret@host:8443/path?api_key=AK&mode=1#frag";

#[tokio::test]
async fn import_restart_read_round_trip_is_lossless() {
    let tmp = TempDir::new();
    let dir = tmp.file("legacy");
    std::fs::create_dir_all(&dir).unwrap();
    // Double-encoded JSON document as a string-pref value.
    let prefs_inner = NESTED_DOC.replace('"', "\\\"");
    std::fs::write(
        dir.join("nuvio_library.json"),
        format!(r#"{{"prefs": "{prefs_inner}"}}"#),
    )
    .unwrap();
    std::fs::write(
        dir.join("nuvio_servers.json"),
        format!(r#"{{"endpoint": "{ENDPOINT}"}}"#),
    )
    .unwrap();

    let db_path = tmp.file("dest.sqlite3");
    let secure_path = tmp.file("ruvio-secure.json");
    {
        let base = SqliteStore::open(db_path.clone()).await.unwrap();
        let secure = FileSecureStore::open(secure_path.clone()).await.unwrap();
        let report = import_legacy_dir(&dir, &base, &secure).await.unwrap();
        assert!(report.complete, "{report:?}");
        assert_eq!(report.secret_keys, 6);
        // Raw kv holds markers only — no secret substrings anywhere.
        for key in base.keys().await.unwrap() {
            let v = base.get(&key).await.unwrap().unwrap();
            for leaked in ["NESTEDKEY", "UTOK", "pw123", "s3cret"] {
                assert!(!v.contains(leaked), "raw kv[{key}] leaked {leaked}");
            }
        }
        assert!(
            base.get("servers_endpoint")
                .await
                .unwrap()
                .unwrap()
                .contains("__ruvio_secret__:"),
            "raw kv should carry markers"
        );
    }

    // --- restart: fresh instances on the same files ---
    let base = SqliteStore::open(db_path).await.unwrap();
    let secure = FileSecureStore::open(secure_path).await.unwrap();
    let store = RehydratingStore::new(Arc::new(base), Arc::new(secure));

    // Addon/server URL exactly as the original (byte-exact).
    assert_eq!(
        store.get("servers_endpoint").await.unwrap().as_deref(),
        Some(ENDPOINT)
    );
    // Nested doc reconstructs the original JSON value exactly
    // (string leaves byte-exact, incl. the URL with its token).
    let prefs_text = store.get("library_prefs").await.unwrap().expect("prefs");
    let prefs: serde_json::Value = serde_json::from_str(&prefs_text).unwrap();
    let original: serde_json::Value = serde_json::from_str(NESTED_DOC).unwrap();
    assert_eq!(prefs, original);
    assert_eq!(
        prefs["server"]["url"],
        serde_json::json!("https://h/x?token=UTOK&mode=full")
    );
    // Typed JSON read through the normal API matches too.
    let via_json: Option<serde_json::Value> =
        store.get_json("library_prefs").await.unwrap();
    assert_eq!(via_json, Some(original));
}

#[tokio::test]
async fn wrapper_put_extracts_secrets_and_get_restores() {
    let base = SqliteStore::open_in_memory().unwrap();
    let secure = ruvio_storage::InMemorySecureStore::default();
    let base_arc = Arc::new(base);
    let secure_arc = Arc::new(secure);
    let store = RehydratingStore::new(base_arc.clone(), secure_arc.clone());

    // URL with userinfo + token param.
    let url = "https://user:pw@h/x?token=T&mode=1";
    store.put("endpoint", url).await.unwrap();
    let raw = base_arc.get("endpoint").await.unwrap().unwrap();
    assert!(raw.contains("__ruvio_secret__:"), "raw: {raw}");
    assert!(!raw.contains("pw@") && !raw.contains("token=T"), "raw: {raw}");
    assert_eq!(store.get("endpoint").await.unwrap().as_deref(), Some(url));
    assert_eq!(
        secure_arc.get("endpoint#userinfo").await.unwrap().as_deref(),
        Some("user:pw")
    );
    assert_eq!(
        secure_arc.get("endpoint#token").await.unwrap().as_deref(),
        Some("T")
    );

    // Whole-key secret: kv holds only the marker.
    store.put("session_token", "abc123").await.unwrap();
    assert_eq!(
        base_arc.get("session_token").await.unwrap().as_deref(),
        Some("__ruvio_secret__:session_token")
    );
    assert_eq!(
        secure_arc.get("session_token").await.unwrap().as_deref(),
        Some("abc123")
    );
    assert_eq!(
        store.get("session_token").await.unwrap().as_deref(),
        Some("abc123")
    );

    // Nested JSON doc written at runtime.
    let doc = r#"{"theme":"dark","api_key":"K"}"#;
    store.put("settings_doc", doc).await.unwrap();
    let raw_doc = base_arc.get("settings_doc").await.unwrap().unwrap();
    assert!(!raw_doc.contains("\"K\""), "raw doc leaked secret: {raw_doc}");
    assert!(raw_doc.contains("__ruvio_secret__:"), "raw doc: {raw_doc}");
    assert_eq!(
        store.get_json_value("settings_doc").await.unwrap(),
        Some(serde_json::json!({"theme": "dark", "api_key": "K"}))
    );

    // Plain values are untouched by extraction/stitching.
    store.put("plain", "hello").await.unwrap();
    assert_eq!(base_arc.get("plain").await.unwrap().as_deref(), Some("hello"));
    assert_eq!(store.get("plain").await.unwrap().as_deref(), Some("hello"));
    assert!(secure_arc.get("plain").await.unwrap().is_none());
}

#[tokio::test]
async fn missing_secret_behind_marker_is_a_read_error() {
    use ruvio_storage::StoreError;

    let tmp = TempDir::new();
    let dir = tmp.file("legacy");
    std::fs::create_dir_all(&dir).unwrap();
    let prefs_inner = NESTED_DOC.replace('"', "\\\"");
    std::fs::write(
        dir.join("nuvio_library.json"),
        format!(r#"{{"prefs": "{prefs_inner}"}}"#),
    )
    .unwrap();
    std::fs::write(dir.join("nuvio_watched.json"), r#"{"m1": "true"}"#).unwrap();

    let base = Arc::new(SqliteStore::open_in_memory().unwrap());
    let secure = Arc::new(ruvio_storage::InMemorySecureStore::default());
    let report = import_legacy_dir(&dir, base.as_ref(), secure.as_ref())
        .await
        .unwrap();
    assert!(report.complete);
    let store = RehydratingStore::new(base.clone(), secure.clone());
    assert!(store.get("library_prefs").await.unwrap().is_some());

    // Remove the secret behind a marker: reads must fail loudly.
    secure.remove("prefs#api_key").await.unwrap();
    let err = store.get("library_prefs").await.unwrap_err();
    assert!(
        matches!(&err, StoreError::Secure(msg) if msg.contains("prefs#api_key")),
        "expected Secure missing-secret error, got {err:?}"
    );
    assert!(
        !err.to_string().contains("__ruvio_secret__:"),
        "error must not itself carry marker payload: {err}"
    );
    let err2 = store.get_json_value("library_prefs").await.unwrap_err();
    assert!(matches!(err2, StoreError::Secure(_)), "{err2:?}");

    // Marker-free keys remain readable.
    assert_eq!(
        store.get("watched_m1").await.unwrap().as_deref(),
        Some("true")
    );
}

#[tokio::test]
async fn ruvio_deleted_items_stay_deleted_across_restart_and_rerun() {
    let tmp = TempDir::new();
    let dir = tmp.file("legacy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("nuvio_library.json"),
        r#"{"plain": "p1", "doc": "{\"theme\": \"dark\", \"token\": \"T1\"}"}"#,
    )
    .unwrap();

    let db_path = tmp.file("dest.sqlite3");
    let secure_path = tmp.file("ruvio-secure.json");
    {
        let base = Arc::new(SqliteStore::open(db_path.clone()).await.unwrap());
        let secure = Arc::new(FileSecureStore::open(secure_path.clone()).await.unwrap());
        let report = import_legacy_dir(&dir, base.as_ref(), secure.as_ref())
            .await
            .unwrap();
        assert!(report.complete, "{report:?}");

        // Delete through the normal API (wrapper): plain item + item
        // carrying a secret; the derived secret goes with it.
        let store = RehydratingStore::new(base.clone(), secure.clone());
        store.remove("library_plain").await.unwrap();
        store.remove("library_doc").await.unwrap();
        assert_eq!(secure.get("doc#token").await.unwrap(), None);
        assert_eq!(base.get("library_doc").await.unwrap(), None);
    }

    // --- restart: reopen both stores, rerun the import ---
    let base = SqliteStore::open(db_path.clone()).await.unwrap();
    let secure = FileSecureStore::open(secure_path.clone()).await.unwrap();
    let report = import_legacy_dir(&dir, &base, &secure).await.unwrap();
    assert!(report.complete, "{report:?}");
    assert_eq!(
        base.get("library_plain").await.unwrap(),
        None,
        "deleted plain item must stay deleted"
    );
    assert_eq!(
        base.get("library_doc").await.unwrap(),
        None,
        "deleted secret-bearing item must stay deleted"
    );
    assert_eq!(
        secure.get("doc#token").await.unwrap(),
        None,
        "derived secret must not be resurrected"
    );

    // Recreating through the normal API clears the tombstone; a
    // further rerun preserves the recreation.
    let base_arc = Arc::new(base);
    let secure_arc = Arc::new(secure);
    let store = RehydratingStore::new(base_arc.clone(), secure_arc.clone());
    store.put("library_plain", "recreated").await.unwrap();
    let report2 = import_legacy_dir(&dir, base_arc.as_ref(), secure_arc.as_ref())
        .await
        .unwrap();
    assert!(report2.complete);
    assert_eq!(
        base_arc.get("library_plain").await.unwrap().as_deref(),
        Some("recreated")
    );
    assert_eq!(base_arc.get("library_doc").await.unwrap(), None);
}
