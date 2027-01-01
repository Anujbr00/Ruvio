//! Migration + gates G1–G3 (Phase 2 §3.3/§3.4):
//! - G1: failed/incomplete migration blocks sync, and the block
//!   survives an app restart (store dropped + reopened from disk).
//! - G2: secrets go to SecureStore only, never the kv store.
//! - G3: unmapped stores block `complete`.
//! - Interrupted import → rerun resumes/completes; corrupt source →
//!   error + still blocked; legacy files byte-identical throughout.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ruvio_storage::{
    assert_sync_allowed, import_legacy_dir, import_ruvio_kv_file, is_secret_key,
    legacy_data_present,
    read_migration_state, write_migration_state, InMemorySecureStore, JsonFileStore,
    KeyValueStore, MigrationError, MigrationState, SecureStore, SqliteStore, StoreError,
    MIGRATION_STATE_KEY,
};

use common::TempDir;

fn write_store(dir: &Path, file: &str, content: &str) -> PathBuf {
    let path = dir.join(file);
    std::fs::write(&path, content).expect("write fixture");
    path
}

/// Byte snapshot of every file in `dir` (legacy-untouched assertions).
fn snapshot(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name().to_string_lossy().to_string();
        let text = std::fs::read_to_string(entry.path()).expect("read fixture");
        out.insert(name, text);
    }
    out
}

fn legacy_dir(tmp: &TempDir) -> PathBuf {
    let dir = tmp.file("legacy");
    std::fs::create_dir_all(&dir).expect("legacy dir");
    dir
}

#[test]
fn secret_classification_uses_segments() {
    for secret in [
        "session_token",
        "userPassword",
        "api_key",
        "api-key",
        "pin",
        "pin_code",
        "auth_token",
        "provider_credentials_trakt",
        "refreshToken",
        // Phase 5 step 1: debrid token-bearing keys.
        "debrid_torbox_api_key_1",
        "debrid_premiumize_api_key_1",
        "debrid_real_debrid_api_key_1",
        "debrid_someprovider_api_key_2",
        "debrid_pending_device_authorization_torbox_1",
        "debrid_pending_device_authorization_premiumize_2",
        "deviceCode",
    ] {
        assert!(is_secret_key(secret), "{secret} should be secret");
    }
    for plain in [
        "author_name",
        "shipping_address",
        "library_1",
        "settings_theme",
        "pinterest_id",
        "debrid_enabled_1",
        "debrid_stream_name_template_1",
        "debrid_preferred_resolver_provider_id_1",
    ] {
        assert!(!is_secret_key(plain), "{plain} should not be secret");
    }
}

#[tokio::test]
async fn happy_path_completes_and_routes_secrets_to_secure_store() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"item1": "[{\"id\":1}]", "item2": "plain"}"#,
    );
    write_store(
        &dir,
        "nuvio_auth.json",
        r#"{"session_token": "tok123", "user_id": "7"}"#,
    );
    write_store(
        &dir,
        "ruvio-kv.json",
        r#"{"settings_theme": "\"dark\"", "provider_credentials_trakt": "SECRETJSON", "author_name": "nuvio"}"#,
    );
    let before = snapshot(&dir);

    let db_path = tmp.file("dest.sqlite3");
    let target = SqliteStore::open(db_path.clone()).await.unwrap();
    let secure = InMemorySecureStore::default();

    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "report: {report:?}");
    assert_eq!(report.secret_keys, 3, "session_token, user_id (secure store), provider_credentials_trakt");
    assert_eq!(report.store_counts.get("nuvio_library"), Some(&2));
    assert_eq!(report.store_counts.get("nuvio_auth"), Some(&2));
    assert_eq!(report.store_counts.get("ruvio-kv"), Some(&3));

    // State persisted + gate open.
    assert_eq!(
        read_migration_state(&target).await.unwrap(),
        MigrationState::Complete
    );
    assert_sync_allowed(&target, false).await.unwrap();

    // kv holds prefixed/plain keys only; secrets absent (keys AND values).
    let kv_keys = target.keys().await.unwrap();
    assert_eq!(
        kv_keys,
        [
            "__migration_manifest__",
            MIGRATION_STATE_KEY,
            "author_name",
            "library_item1",
            "library_item2",
            "settings_theme"
        ]
    );
    for key in &kv_keys {
        let value = target.get(key).await.unwrap().unwrap();
        assert!(!value.contains("tok123"), "secret leaked into kv[{key}]");
        assert!(!value.contains("SECRETJSON"), "secret leaked into kv[{key}]");
    }
    assert_eq!(
        target.get("library_item1").await.unwrap().as_deref(),
        Some("[{\"id\":1}]")
    );
    assert_eq!(
        target.get("settings_theme").await.unwrap().as_deref(),
        Some("\"dark\"")
    );

    // Secure store holds everything secret-classified / secure-mapped.
    assert_eq!(
        secure.get("session_token").await.unwrap().as_deref(),
        Some("tok123")
    );
    assert_eq!(secure.get("user_id").await.unwrap().as_deref(), Some("7"));
    assert_eq!(
        secure
            .get("provider_credentials_trakt")
            .await
            .unwrap()
            .as_deref(),
        Some("SECRETJSON")
    );

    // Legacy files untouched.
    assert_eq!(snapshot(&dir), before);

    // Rerun is idempotent: nothing new imported, still complete.
    let report2 = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report2.complete);
    assert_eq!(report2.skipped_existing, 7);
    assert!(report2.store_counts.values().all(|&c| c == 0));
    assert_eq!(snapshot(&dir), before);
}

#[tokio::test]
async fn json_store_imports_into_sqlite() {
    let tmp = TempDir::new();
    let source = write_store(
        tmp.path(),
        "ruvio-kv.json",
        r#"{"library_9": "[9]", "settings_lang": "\"en\"", "session_token": "abc"}"#,
    );
    let before = std::fs::read_to_string(&source).unwrap();

    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    let report = import_ruvio_kv_file(&source, &target, &secure).await.unwrap();

    assert!(report.complete);
    assert_eq!(report.secret_keys, 1);
    assert_eq!(
        target.get("library_9").await.unwrap().as_deref(),
        Some("[9]")
    );
    assert_eq!(
        target.get("settings_lang").await.unwrap().as_deref(),
        Some("\"en\"")
    );
    assert_eq!(target.get("session_token").await.unwrap(), None);
    assert_eq!(
        secure.get("session_token").await.unwrap().as_deref(),
        Some("abc")
    );
    // Legacy source untouched, byte-identical.
    assert_eq!(std::fs::read_to_string(&source).unwrap(), before);
    assert_sync_allowed(&target, false).await.unwrap();
}

#[tokio::test]
async fn interrupted_import_blocks_sync_across_restart_then_rerun_completes() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(&dir, "nuvio_calendar.json", r#"{"series1": "{}"}"#);
    write_store(&dir, "nuvio_library.json", r#"{"item1": "a", "item2": "b"}"#);
    // Corrupt store sorts last: calendar + library import, then failure.
    write_store(&dir, "nuvio_watched.json", "{not valid json");
    let before = snapshot(&dir);

    let db_path = tmp.file("dest.sqlite3");
    let secure = InMemorySecureStore::default();
    {
        let target = SqliteStore::open(db_path.clone()).await.unwrap();
        let err = import_legacy_dir(&dir, &target, &secure).await.unwrap_err();
        assert!(
            matches!(&err, MigrationError::CorruptStore { store, .. } if store == "nuvio_watched"),
            "expected CorruptStore(nuvio_watched), got {err:?}"
        );
        // Partial progress retained; gate already blocked in-process.
        assert_eq!(
            target.get("library_item1").await.unwrap().as_deref(),
            Some("a")
        );
        assert!(matches!(
            assert_sync_allowed(&target, false).await,
            Err(StoreError::MigrationBlocked(_))
        ));
    }
    // Legacy untouched by the failed run.
    assert_eq!(snapshot(&dir), before);

    // --- app restart: brand-new instance on the same DB file ---
    let target = SqliteStore::open(db_path.clone()).await.unwrap();
    assert!(matches!(
        read_migration_state(&target).await.unwrap(),
        MigrationState::Failed { .. }
    ));
    assert!(
        matches!(
            assert_sync_allowed(&target, false).await,
            Err(StoreError::MigrationBlocked(_))
        ),
        "failed migration must still block sync after restart"
    );

    // Repair the corrupt source (test-side fix; importer never writes it)
    // and rerun: resumes, skips existing keys, completes.
    write_store(&dir, "nuvio_watched.json", r#"{"m1": "true"}"#);
    let repaired = snapshot(&dir);
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "report: {report:?}");
    assert_eq!(report.skipped_existing, 3, "calendar(1) + library(2) already in");
    assert_eq!(report.store_counts.get("nuvio_calendar"), Some(&0));
    assert_eq!(report.store_counts.get("nuvio_library"), Some(&0));
    assert_eq!(report.store_counts.get("nuvio_watched"), Some(&1));
    assert_eq!(
        target.get("calendar_series1").await.unwrap().as_deref(),
        Some("{}")
    );
    assert_eq!(
        target.get("watched_m1").await.unwrap().as_deref(),
        Some("true")
    );
    assert_sync_allowed(&target, false).await.unwrap();
    assert_eq!(snapshot(&dir), repaired, "rerun must not modify legacy files");
}

#[tokio::test]
async fn corrupt_source_from_start_leaves_no_partial_data() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(&dir, "nuvio_library.json", "[[[broken");
    let before = snapshot(&dir);

    // JSON backend this time (block must persist on disk there too).
    let kv_path = tmp.file("ruvio-kv.json");
    let target = JsonFileStore::open(kv_path.clone()).await.unwrap();
    let secure = InMemorySecureStore::default();
    let err = import_legacy_dir(&dir, &target, &secure).await.unwrap_err();
    assert!(matches!(err, MigrationError::CorruptStore { .. }), "{err:?}");

    // Only the persisted state key exists — no partial user data.
    assert_eq!(target.keys().await.unwrap(), [MIGRATION_STATE_KEY]);
    assert!(matches!(
        read_migration_state(&target).await.unwrap(),
        MigrationState::Failed { .. }
    ));
    assert_eq!(snapshot(&dir), before);

    // Restart on the JSON file: still blocked.
    let reopened = JsonFileStore::open(kv_path).await.unwrap();
    assert!(matches!(
        assert_sync_allowed(&reopened, false).await,
        Err(StoreError::MigrationBlocked(_))
    ));
}

#[tokio::test]
async fn unmapped_store_blocks_completeness_g3() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(&dir, "nuvio_library.json", r#"{"item1": "a"}"#);
    write_store(&dir, "nuvio_search_history.json", r#"{"q1": "dune"}"#);

    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();

    assert!(!report.complete);
    assert_eq!(report.unmapped_stores, ["nuvio_search_history"]);
    assert_eq!(
        read_migration_state(&target).await.unwrap(),
        MigrationState::Incomplete {
            pending: vec!["nuvio_search_history".to_string()]
        }
    );
    // Mapped data imported; sync still blocked.
    assert_eq!(
        target.get("library_item1").await.unwrap().as_deref(),
        Some("a")
    );
    assert!(matches!(
        assert_sync_allowed(&target, false).await,
        Err(StoreError::MigrationBlocked(_))
    ));

    // Removing the unmapped store + rerun completes.
    std::fs::remove_file(dir.join("nuvio_search_history.json")).unwrap();
    let report2 = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report2.complete);
    assert_sync_allowed(&target, false).await.unwrap();
}

#[tokio::test]
async fn droppable_member_access_store_does_not_block_completeness() {
    // Phase 3 close (user-approved): `nuvio_member_access` holds only
    // server-derived cache (see DROPPABLE_STORES justification), so a
    // legacy dir containing it imports complete and sync is allowed;
    // a still-unmapped store alongside it still blocks (G3).
    use ruvio_storage::DROPPABLE_STORES;
    assert!(DROPPABLE_STORES.iter().any(|(name, why)| {
        *name == "nuvio_member_access" && why.contains("get_my_member_access")
    }));

    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(&dir, "nuvio_library.json", r#"{"item1": "a"}"#);
    write_store(
        &dir,
        "nuvio_member_access.json",
        r#"{"access_payload_1": "{\"userId\":\"u1\",\"tier\":\"PREMIUM\"}"}"#,
    );

    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "droppable store must not block G3: {report:?}");
    assert!(report.unmapped_stores.is_empty());
    assert_sync_allowed(&target, false).await.unwrap();
    // Nothing from the droppable store was imported.
    assert_eq!(
        target.get("access_payload_1").await.unwrap(),
        None,
        "droppable payload must not land in the kv store"
    );

    // A still-unmapped neighbour still blocks completeness.
    write_store(&dir, "nuvio_search_history.json", r#"{"q1": "dune"}"#);
    let report2 = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(!report2.complete);
    assert_eq!(report2.unmapped_stores, ["nuvio_search_history"]);
}

#[tokio::test]
async fn continue_watching_and_resume_prompt_stores_import_step4() {
    // Phase 3 step 4 (Q1-A): the two stores are mapped with ""
    // prefixes, so their keys land verbatim and they no longer
    // block completeness; a still-unmapped store still does.
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(
        &dir,
        "nuvio_continue_watching_preferences.json",
        r#"{"continue_watching_preferences_payload_1": "{\"style\":\"Wide\"}"}"#,
    );
    write_store(
        &dir,
        "nuvio_resume_prompt.json",
        r#"{"was_in_player_1": true, "last_player_video_id_1": "tt1:1:2"}"#,
    );
    write_store(&dir, "nuvio_search_history.json", r#"{"q1": "dune"}"#);

    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(!report.complete);
    assert_eq!(
        report.unmapped_stores, ["nuvio_search_history"],
        "CW preferences + resume prompt no longer block completeness"
    );

    // Keys landed verbatim ("" prefix): the payload string is
    // untouched; the JSON bool is stored as its JSON text.
    assert_eq!(
        target
            .get("continue_watching_preferences_payload_1")
            .await
            .unwrap()
            .as_deref(),
        Some(r#"{"style":"Wide"}"#)
    );
    assert_eq!(
        target.get("was_in_player_1").await.unwrap().as_deref(),
        Some("true")
    );
    assert_eq!(
        target
            .get("last_player_video_id_1")
            .await
            .unwrap()
            .as_deref(),
        Some("tt1:1:2")
    );

    // Removing the still-unmapped store + rerun completes.
    std::fs::remove_file(dir.join("nuvio_search_history.json")).unwrap();
    let report2 = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report2.complete);
    assert_sync_allowed(&target, false).await.unwrap();
}

#[tokio::test]
async fn incomplete_state_blocks_sync_after_restart_on_both_backends() {
    let tmp = TempDir::new();
    let state = MigrationState::Incomplete {
        pending: vec!["nuvio_watched".to_string()],
    };

    // JSON backend.
    let json_path = tmp.file("kv.json");
    {
        let store = JsonFileStore::open(json_path.clone()).await.unwrap();
        write_migration_state(&store, &state).await.unwrap();
    }
    let reopened = JsonFileStore::open(json_path).await.unwrap();
    assert_eq!(read_migration_state(&reopened).await.unwrap(), state);
    assert!(matches!(
        assert_sync_allowed(&reopened, false).await,
        Err(StoreError::MigrationBlocked(msg)) if msg.contains("nuvio_watched")
    ));

    // SQLite backend.
    let db_path = tmp.file("kv.sqlite3");
    {
        let store = SqliteStore::open(db_path.clone()).await.unwrap();
        write_migration_state(&store, &state).await.unwrap();
    }
    let reopened = SqliteStore::open(db_path).await.unwrap();
    assert_eq!(read_migration_state(&reopened).await.unwrap(), state);
    assert!(matches!(
        assert_sync_allowed(&reopened, false).await,
        Err(StoreError::MigrationBlocked(msg)) if msg.contains("nuvio_watched")
    ));

    // Fresh stores (never migrated) do not block.
    let fresh = JsonFileStore::open(tmp.file("fresh.json")).await.unwrap();
    assert_eq!(
        read_migration_state(&fresh).await.unwrap(),
        MigrationState::NotStarted
    );
    assert_sync_allowed(&fresh, false).await.unwrap();
    // Same fresh store, but legacy data exists unimported: blocked.
    assert!(matches!(
        assert_sync_allowed(&fresh, true).await,
        Err(StoreError::MigrationBlocked(msg)) if msg.contains("legacy")
    ));
}

#[tokio::test]
async fn never_imported_legacy_data_blocks_sync() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    // Empty legacy dir: no data, no block.
    assert!(!legacy_data_present(&dir));
    // Kotlin SharedPreferences XML present: legacy data exists.
    write_store(&dir, "nuvio_library.xml", "<map></map>");
    assert!(legacy_data_present(&dir));
    // Missing dir: no data.
    assert!(!legacy_data_present(&tmp.file("does-not-exist")));

    // Fresh destination (no marker) + legacy present => blocked.
    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    assert_eq!(
        read_migration_state(&target).await.unwrap(),
        MigrationState::NotStarted
    );
    assert!(matches!(
        assert_sync_allowed(&target, true).await,
        Err(StoreError::MigrationBlocked(msg)) if msg.contains("legacy")
    ));
    assert_sync_allowed(&target, false).await.unwrap();

    // Once imported (complete marker), legacy presence no longer blocks.
    write_migration_state(&target, &MigrationState::Complete)
        .await
        .unwrap();
    assert_sync_allowed(&target, true).await.unwrap();
}

#[tokio::test]
async fn nested_and_url_secrets_never_reach_kv() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    // Double-encoded JSON document as a string-pref value: secrets nested
    // inside an object, a nested object, a URL query, and a list element.
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"prefs": "{\"theme\":\"dark\",\"api_key\":\"NESTEDKEY\",\"server\":{\"url\":\"https://h/x?token=UTOK&mode=full\",\"password\":\"pw123\"},\"nested_list\":[{\"token\":\"LT\"},{\"label\":\"ok\"}]}"}"#,
    );
    // URL with userinfo + secret query param as a plain string value.
    write_store(
        &dir,
        "nuvio_servers.json",
        r#"{"endpoint": "https://user:s3cret@host:8443/path?api_key=AK&mode=1#frag", "plain": "https://h/no-secrets?x=1"}"#,
    );

    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "{report:?}");

    // kv copy of the nested doc: secrets replaced by markers (lossless —
    // RehydratingStore stitches originals back on read; see rehydrate tests).
    let prefs_text = target.get("library_prefs").await.unwrap().expect("prefs in kv");
    let prefs: serde_json::Value = serde_json::from_str(&prefs_text).expect("prefs is JSON");
    assert_eq!(
        prefs,
        serde_json::json!({
            "theme": "dark",
            "api_key": "__ruvio_secret__:prefs#api_key",
            "server": {
                "url": "https://h/x?token=__ruvio_secret__:prefs#server.url:token&mode=full",
                "password": "__ruvio_secret__:prefs#server.password"
            },
            "nested_list": [
                {"token": "__ruvio_secret__:prefs#nested_list.0.token"},
                {"label": "ok"}
            ]
        })
    );
    for leaked in ["NESTEDKEY", "UTOK", "pw123", "LT"] {
        assert!(!prefs_text.contains(leaked), "kv leaked {leaked}: {prefs_text}");
    }

    // URL value: userinfo + secret param replaced by markers, rest intact.
    assert_eq!(
        target.get("servers_endpoint").await.unwrap().as_deref(),
        Some("https://__ruvio_secret__:endpoint#userinfo@host:8443/path?api_key=__ruvio_secret__:endpoint#api_key&mode=1#frag")
    );
    assert_eq!(
        target.get("servers_plain").await.unwrap().as_deref(),
        Some("https://h/no-secrets?x=1")
    );
    for key in target.keys().await.unwrap() {
        if key == MIGRATION_STATE_KEY || key == "__migration_manifest__" {
            continue;
        }
        let v = target.get(&key).await.unwrap().unwrap();
        for leaked in ["s3cret", "AK"] {
            assert!(!v.contains(leaked), "kv[{key}] leaked {leaked}: {v}");
        }
    }

    // Every extracted secret landed in the SecureStore under derived keys.
    assert_eq!(secure.get("prefs#api_key").await.unwrap().as_deref(), Some("NESTEDKEY"));
    assert_eq!(
        secure.get("prefs#server.password").await.unwrap().as_deref(),
        Some("pw123")
    );
    assert_eq!(
        secure.get("prefs#server.url:token").await.unwrap().as_deref(),
        Some("UTOK")
    );
    assert_eq!(
        secure.get("prefs#nested_list.0.token").await.unwrap().as_deref(),
        Some("LT")
    );
    assert_eq!(
        secure.get("endpoint#userinfo").await.unwrap().as_deref(),
        Some("user:s3cret")
    );
    assert_eq!(secure.get("endpoint#api_key").await.unwrap().as_deref(), Some("AK"));
    assert_eq!(report.secret_keys, 6);
}

#[tokio::test]
async fn rerun_after_source_change_picks_up_new_values() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"item1": "v1", "item2": "keep"}"#,
    );
    write_store(&dir, "nuvio_watched.json", "{broken");

    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    // First run imports library (v1), then fails on watched.
    assert!(import_legacy_dir(&dir, &target, &secure).await.is_err());
    assert_eq!(
        target.get("library_item1").await.unwrap().as_deref(),
        Some("v1")
    );

    // Source changes before the rerun: item1 edited, watched repaired.
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"item1": "v2", "item2": "keep"}"#,
    );
    write_store(&dir, "nuvio_watched.json", r#"{"m1": "true"}"#);
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "{report:?}");
    // Changed value overwritten; identical value skipped.
    assert_eq!(
        target.get("library_item1").await.unwrap().as_deref(),
        Some("v2")
    );
    assert_eq!(
        target.get("library_item2").await.unwrap().as_deref(),
        Some("keep")
    );
    assert_eq!(report.store_counts.get("nuvio_library"), Some(&1));
    assert_eq!(report.skipped_existing, 1);
}

// ---------- Reconciliation / dirty preservation / detection ----------

#[tokio::test]
async fn source_key_deletion_and_rename_reconcile_without_touching_ruvio_data() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"item1": "a", "item2": "b", "item3": "c", "prefs": "{\"theme\": \"dark\", \"token\": \"T1\"}"}"#,
    );
    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete);
    assert_eq!(
        secure.get("prefs#token").await.unwrap().as_deref(),
        Some("T1")
    );

    // Data created by Ruvio itself (never manifested), incl. a
    // prefix-colliding key:
    target.put("library_ruvio_new", "mine").await.unwrap();
    target.put("settings_ruvio_theme", "x").await.unwrap();

    // Source: item2 deleted, item3 renamed to item4, prefs deleted.
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"item1": "a", "item4": "c", "other": "new"}"#,
    );
    let report2 = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report2.complete, "{report2:?}");

    assert_eq!(target.get("library_item1").await.unwrap().as_deref(), Some("a"));
    assert_eq!(target.get("library_item2").await.unwrap(), None, "stale key must be deleted");
    assert_eq!(target.get("library_item3").await.unwrap(), None, "renamed-away key must be deleted");
    assert_eq!(target.get("library_item4").await.unwrap().as_deref(), Some("c"));
    assert_eq!(target.get("library_other").await.unwrap().as_deref(), Some("new"));
    assert_eq!(target.get("library_prefs").await.unwrap(), None);
    assert_eq!(secure.get("prefs#token").await.unwrap(), None, "stale secret must be deleted");
    assert_eq!(
        target.get("library_ruvio_new").await.unwrap().as_deref(),
        Some("mine"),
        "Ruvio-created data must survive reconciliation"
    );
    assert_eq!(
        target.get("settings_ruvio_theme").await.unwrap().as_deref(),
        Some("x")
    );
}

#[tokio::test]
async fn rerun_after_completion_preserves_ruvio_edits() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"item1": "orig", "item2": "keep2", "prefs": "{\"api_key\": \"ORIG\", \"t\": \"1\"}"}"#,
    );
    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    assert!(import_legacy_dir(&dir, &target, &secure).await.unwrap().complete);

    // Ruvio edits after completion: a kv value and a derived secret.
    target.put("library_item1", "ruvio-edit").await.unwrap();
    secure.put("prefs#api_key", "rotated").await.unwrap();

    // Source changes underneath: item1 edited upstream, item2 deleted,
    // secret rotated upstream, prefs.t changed.
    write_store(
        &dir,
        "nuvio_library.json",
        r#"{"item1": "src-v2", "prefs": "{\"api_key\": \"src-rotated\", \"t\": \"2\"}"}"#,
    );
    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "{report:?}");

    assert_eq!(
        target.get("library_item1").await.unwrap().as_deref(),
        Some("ruvio-edit"),
        "rerun must not overwrite a newer Ruvio edit"
    );
    assert_eq!(
        target.get("library_item2").await.unwrap(),
        None,
        "untouched owned key deleted upstream is still reconciled"
    );
    assert_eq!(
        secure.get("prefs#api_key").await.unwrap().as_deref(),
        Some("rotated"),
        "rerun must not overwrite a Ruvio-rotated secret"
    );
    // Untouched kv doc IS reconciled (t=2), secret marker preserved.
    let prefs: serde_json::Value =
        serde_json::from_str(&target.get("library_prefs").await.unwrap().unwrap()).unwrap();
    assert_eq!(prefs["t"], serde_json::json!("2"));
    assert_eq!(prefs["api_key"], serde_json::json!("__ruvio_secret__:prefs#api_key"));
}

/// Store wrapper that fails the Nth put (mid-write crash simulation).
struct FailAfterPuts {
    inner: SqliteStore,
    puts: std::sync::atomic::AtomicUsize,
    fail_at: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl KeyValueStore for FailAfterPuts {
    async fn get(&self, key: &str) -> ruvio_storage::StoreResult<Option<String>> {
        self.inner.get(key).await
    }
    async fn put(&self, key: &str, value: &str) -> ruvio_storage::StoreResult<()> {
        let n = self.puts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if n >= self.fail_at.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected put failure",
            )));
        }
        self.inner.put(key, value).await
    }
    async fn remove(&self, key: &str) -> ruvio_storage::StoreResult<()> {
        self.inner.remove(key).await
    }
    async fn clear(&self) -> ruvio_storage::StoreResult<()> {
        self.inner.clear().await
    }
    async fn keys(&self) -> ruvio_storage::StoreResult<Vec<String>> {
        self.inner.keys().await
    }
}

#[tokio::test]
async fn partial_crash_mid_write_then_source_delete_rerun_clean() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(&dir, "nuvio_library.json", r#"{"a": "1", "b": "2", "c": "3"}"#);

    let inner = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    // Put order: 1=state, 2=manifest(plan-first), 3=write a, 4=write b -> fail.
    let wrap = FailAfterPuts {
        inner,
        puts: AtomicUsize::new(0),
        fail_at: AtomicUsize::new(4),
    };
    let secure = InMemorySecureStore::default();
    let err = import_legacy_dir(&dir, &wrap, &secure).await.unwrap_err();
    assert!(matches!(err, MigrationError::Store(StoreError::Io(_))), "{err:?}");
    assert_eq!(wrap.get("library_a").await.unwrap().as_deref(), Some("1"));
    assert_eq!(wrap.get("library_b").await.unwrap(), None);
    assert!(matches!(
        assert_sync_allowed(&wrap, false).await,
        Err(StoreError::MigrationBlocked(_))
    ));

    // Disarm; Ruvio writes its own key; source deletes b (never landed).
    wrap.fail_at.store(usize::MAX, Ordering::SeqCst);
    wrap.put("library_ruvio", "mine").await.unwrap();
    write_store(&dir, "nuvio_library.json", r#"{"a": "1", "c": "3"}"#);

    let report = import_legacy_dir(&dir, &wrap, &secure).await.unwrap();
    assert!(report.complete, "{report:?}");
    assert_eq!(wrap.get("library_a").await.unwrap().as_deref(), Some("1"));
    assert_eq!(wrap.get("library_b").await.unwrap(), None, "no stale b may remain");
    assert_eq!(wrap.get("library_c").await.unwrap().as_deref(), Some("3"));
    assert_eq!(
        wrap.get("library_ruvio").await.unwrap().as_deref(),
        Some("mine"),
        "Ruvio-created data must survive the reconciling rerun"
    );
    assert_sync_allowed(&wrap, false).await.unwrap();
}

#[tokio::test]
async fn fresh_install_ruvio_files_are_not_legacy_and_platform_gate() {
    use ruvio_storage::assert_sync_allowed_for_platform;

    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    // Fresh install: only Ruvio's own live files.
    write_store(&dir, "ruvio-kv.json", "{}");
    write_store(&dir, "ruvio-secure.json", "{}");
    write_store(&dir, "dest.sqlite3", "");
    assert!(
        !legacy_data_present(&dir),
        "Ruvio's own JSON files must not be mistaken for legacy data"
    );
    // A Kotlin prefs file (SharedPreferences XML) counts as legacy.
    write_store(&dir, "nuvio_library.xml", "<map/>");
    assert!(legacy_data_present(&dir));

    let fresh_sqlite = tmp.file("fresh.sqlite3");
    let complete_dir = {
        let d = tmp.file("ruvio-only");
        std::fs::create_dir_all(&d).unwrap();
        write_store(&d, "ruvio-kv.json", "{}");
        d
    };
    {
        let store = SqliteStore::open(fresh_sqlite.clone()).await.unwrap();
        // No marker + Ruvio-only dir => allowed (fresh install).
        assert_sync_allowed_for_platform(&store, Some(&complete_dir))
            .await
            .unwrap();
        // No marker + real legacy dir => blocked.
        assert!(matches!(
            assert_sync_allowed_for_platform(&store, Some(&dir)).await,
            Err(StoreError::MigrationBlocked(_))
        ));
        // Completed marker => allowed regardless of legacy presence.
        write_migration_state(&store, &MigrationState::Complete)
            .await
            .unwrap();
        assert_sync_allowed_for_platform(&store, Some(&dir)).await.unwrap();
    }
}

/// Phase 5 step 1: every debrid token-bearing key imports to
/// the SecureStore only (API keys whole-key; pending device
/// authorizations whole-key after the `authorization`
/// classifier segment; URL-embedded template secrets extracted
/// with markers). Non-secret settings land in kv; no token
/// substring appears anywhere in kv; rerun is idempotent.
#[tokio::test]
async fn debrid_keys_import_to_secure_only() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    write_store(
        &dir,
        "nuvio_debrid_settings.json",
        r#"{
            "debrid_enabled_1": true,
            "debrid_torbox_api_key_1": "TORBOXSECRET",
            "debrid_premiumize_api_key_1": "PREMIUMIZESECRET",
            "debrid_real_debrid_api_key_1": "RDSECRET",
            "debrid_pending_device_authorization_torbox_1": "{\"providerId\":\"torbox\",\"deviceCode\":\"TORBOXDEVICESECRET\",\"userCode\":\"U1\"}",
            "debrid_pending_device_authorization_premiumize_1": "{\"providerId\":\"premiumize\",\"deviceCode\":\"PMDEVICESECRET\",\"userCode\":\"U2\"}",
            "debrid_stream_name_template_1": "https://x.test/dl?api_key=TEMPLATESECRET&file=1",
            "debrid_instant_playback_preparation_limit_1": 3
        }"#,
    );
    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();

    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "report: {report:?}");

    for (key, want) in [
        ("debrid_torbox_api_key_1", "TORBOXSECRET"),
        ("debrid_premiumize_api_key_1", "PREMIUMIZESECRET"),
        ("debrid_real_debrid_api_key_1", "RDSECRET"),
        (
            "debrid_pending_device_authorization_torbox_1",
            "{\"providerId\":\"torbox\",\"deviceCode\":\"TORBOXDEVICESECRET\",\"userCode\":\"U1\"}",
        ),
        (
            "debrid_pending_device_authorization_premiumize_1",
            "{\"providerId\":\"premiumize\",\"deviceCode\":\"PMDEVICESECRET\",\"userCode\":\"U2\"}",
        ),
        ("debrid_stream_name_template_1#api_key", "TEMPLATESECRET"),
    ] {
        assert_eq!(
            secure.get(key).await.unwrap().as_deref(),
            Some(want),
            "secure[{key}]"
        );
    }

    let kv_keys = target.keys().await.unwrap();
    for present in [
        "settings_debrid_enabled_1",
        "settings_debrid_stream_name_template_1",
        "settings_debrid_instant_playback_preparation_limit_1",
    ] {
        assert!(kv_keys.contains(&present.to_string()), "{present} in {kv_keys:?}");
    }
    for absent in [
        "settings_debrid_torbox_api_key_1",
        "settings_debrid_premiumize_api_key_1",
        "settings_debrid_real_debrid_api_key_1",
        "settings_debrid_pending_device_authorization_torbox_1",
        "settings_debrid_pending_device_authorization_premiumize_1",
    ] {
        assert!(!kv_keys.contains(&absent.to_string()), "{absent} must not be in kv");
    }
    for key in &kv_keys {
        let value = target.get(key).await.unwrap().unwrap();
        for token in [
            "TORBOXSECRET",
            "PREMIUMIZESECRET",
            "RDSECRET",
            "TORBOXDEVICESECRET",
            "PMDEVICESECRET",
            "TEMPLATESECRET",
        ] {
            assert!(!value.contains(token), "{token} leaked into kv[{key}]");
        }
    }

    // Rerun idempotent: 9 planned ops all skipped-existing.
    let report2 = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report2.complete);
    assert_eq!(report2.skipped_existing, 9);
    assert!(report2.store_counts.values().all(|&c| c == 0));
}

/// Phase 5 step 1 scrub: a pending-authorization payload that
/// already sits in kv plaintext (written by a pre-fix import,
/// here simulated as a foreign entry) is moved to SecureStore
/// secure-first and deleted from kv on the next import.
#[tokio::test]
async fn debrid_pending_auth_foreign_kv_entry_is_scrubbed_on_import() {
    let tmp = TempDir::new();
    let dir = legacy_dir(&tmp);
    let payload = r#"{"providerId":"torbox","deviceCode":"LEGACYDEVICESECRET"}"#;
    let doc = format!(
        r#"{{"debrid_pending_device_authorization_torbox_1": {payload:?}}}"#
    );
    write_store(&dir, "nuvio_debrid_settings.json", &doc);
    let target = SqliteStore::open(tmp.file("dest.sqlite3")).await.unwrap();
    let secure = InMemorySecureStore::default();
    target
        .put(
            "settings_debrid_pending_device_authorization_torbox_1",
            payload,
        )
        .await
        .unwrap();

    let report = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report.complete, "report: {report:?}");
    assert_eq!(
        secure
            .get("debrid_pending_device_authorization_torbox_1")
            .await
            .unwrap()
            .as_deref(),
        Some(payload)
    );
    assert!(
        target
            .get("settings_debrid_pending_device_authorization_torbox_1")
            .await
            .unwrap()
            .is_none(),
        "kv plaintext must be scrubbed"
    );
}
