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
    ] {
        assert!(is_secret_key(secret), "{secret} should be secret");
    }
    for plain in ["author_name", "shipping_address", "library_1", "settings_theme", "pinterest_id"] {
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
    assert_sync_allowed(&target).await.unwrap();

    // kv holds prefixed/plain keys only; secrets absent (keys AND values).
    let kv_keys = target.keys().await.unwrap();
    assert_eq!(
        kv_keys,
        [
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
    assert_sync_allowed(&target).await.unwrap();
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
            assert_sync_allowed(&target).await,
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
            assert_sync_allowed(&target).await,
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
    assert_sync_allowed(&target).await.unwrap();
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
        assert_sync_allowed(&reopened).await,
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
        assert_sync_allowed(&target).await,
        Err(StoreError::MigrationBlocked(_))
    ));

    // Removing the unmapped store + rerun completes.
    std::fs::remove_file(dir.join("nuvio_search_history.json")).unwrap();
    let report2 = import_legacy_dir(&dir, &target, &secure).await.unwrap();
    assert!(report2.complete);
    assert_sync_allowed(&target).await.unwrap();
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
        assert_sync_allowed(&reopened).await,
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
        assert_sync_allowed(&reopened).await,
        Err(StoreError::MigrationBlocked(msg)) if msg.contains("nuvio_watched")
    ));

    // Fresh stores (never migrated) do not block.
    let fresh = JsonFileStore::open(tmp.file("fresh.json")).await.unwrap();
    assert_eq!(
        read_migration_state(&fresh).await.unwrap(),
        MigrationState::NotStarted
    );
    assert_sync_allowed(&fresh).await.unwrap();
}
