//! G1 gate at the sync boundary: incomplete/failed migration state
//! refuses every push with the typed [`SyncError::MigrationBlocked`]
//! before any network call. The Supabase client here points at the
//! default backend config but is never reached — the gate returns
//! first — so these tests are fully offline.

use std::sync::Arc;

use ruvio_config::RuntimeConfigs;
use ruvio_net::HttpCore;
use ruvio_library::{
    watch_progress_payload_key, watched_payload_key, MAX_RESTORABLE_WATCHED_PAYLOAD_CHARS,
};
use ruvio_storage::{
    write_migration_state, KeyValueStore, MemoryStore, MigrationState,
};
use ruvio_supabase::SupabaseClient;
use ruvio_sync::{SupabaseSyncClient, SyncError};

fn client_with_gate(store: Arc<MemoryStore>) -> SupabaseSyncClient {
    let configs = RuntimeConfigs::from_env();
    let http = HttpCore::new(configs.official_configuration(), "ruvio-gate-test".to_string())
        .expect("http core");
    let supabase = SupabaseClient::new(http);
    SupabaseSyncClient::new(supabase).with_migration_store(store)
}

#[tokio::test]
async fn incomplete_migration_blocks_pushes_with_typed_error() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(
        store.as_ref(),
        &MigrationState::Incomplete {
            pending: vec!["nuvio_watched".to_string()],
        },
    )
    .await
    .unwrap();
    let client = client_with_gate(store);

    let err = client.push_library_items(1, &[]).await.unwrap_err();
    let typed = err
        .downcast_ref::<SyncError>()
        .expect("blocked push must be a typed SyncError::MigrationBlocked");
    assert!(
        matches!(typed, SyncError::MigrationBlocked(msg) if msg.contains("nuvio_watched")),
        "{typed:?}"
    );

    // Deletes are pushes too.
    let err = client.delete_watched(1, &["k".to_string()]).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::MigrationBlocked(_))
    ));

    let err = client
        .push_provider_credentials(1, &[])
        .await
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::MigrationBlocked(_))
    ));
}

#[tokio::test]
async fn failed_migration_blocks_pushes() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(
        store.as_ref(),
        &MigrationState::Failed {
            error: "corrupt legacy store 'nuvio_watched': expected value".to_string(),
        },
    )
    .await
    .unwrap();
    let client = client_with_gate(store);

    let err = client.push_watched(1, &[]).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::MigrationBlocked(msg)) if msg.contains("nuvio_watched")
    ));
    let err = client.push_progress(1, &[]).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::MigrationBlocked(_))
    ));
}

#[tokio::test]
async fn unimported_legacy_data_blocks_push_without_marker() {
    // Fresh gate store (NotStarted) + legacy data present => blocked.
    let store = Arc::new(MemoryStore::new());
    let client = client_with_gate(store).with_legacy_data_present(true);
    let err = client.push_library_items(1, &[]).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::MigrationBlocked(msg)) if msg.contains("legacy")
    ));
}

#[tokio::test]
async fn marker_in_outgoing_payload_is_refused_before_network() {
    // Gate open (migration complete): payload scan must still refuse
    // marker-bearing payloads before any RPC is attempted.
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    let client = client_with_gate(store);

    let payload = serde_json::json!({
        "servers": [{"url": "https://h/?api_key=__ruvio_secret__:endpoint#api_key"}]
    });
    let err = client.push_media_servers(1, payload).await.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::SecretMarkerLeak)),
        "{err:?}"
    );
    assert!(!err.to_string().contains("__ruvio_secret__"), "{err}");

    // Ref-object form, nested deeply.
    let payload2 = serde_json::json!({
        "doc": {"nested": [{"__ruvio_secret_ref__": "prefs#api_key"}]}
    });
    let err2 = client.push_collections(1, payload2).await.unwrap_err();
    assert!(matches!(
        err2.downcast_ref::<SyncError>(),
        Some(SyncError::SecretMarkerLeak)
    ));
    assert!(!err2.to_string().contains("__ruvio_secret_ref__"), "{err2}");
}

// ---------- Part A: unreadable persisted payloads block pushes ----------
//
// The gate inspects the persisted payloads directly, so these
// tests never construct a repository: the store is seeded raw and
// a fresh client (the post-restart state) must refuse every
// watched/progress push/delete with nothing sent.

#[tokio::test]
async fn corrupt_watched_payload_refuses_pushes_before_any_load() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    store
        .put(&watched_payload_key(1), "{not json")
        .await
        .unwrap();
    let client = client_with_gate(store);

    for err in [
        client.push_watched(1, &[]).await.unwrap_err(),
        client.push_progress(1, &[]).await.unwrap_err(),
        client.delete_watched(1, &["k".to_string()]).await.unwrap_err(),
        client
            .delete_progress(1, &["k".to_string()])
            .await
            .unwrap_err(),
    ] {
        assert!(
            matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MigrationBlocked(msg)) if msg.contains("watched")),
            "{err:?}"
        );
    }
}

#[tokio::test]
async fn oversized_watched_payload_refuses_pushes() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    let oversized = "x".repeat(MAX_RESTORABLE_WATCHED_PAYLOAD_CHARS + 1);
    store
        .put(&watched_payload_key(1), &oversized)
        .await
        .unwrap();
    let client = client_with_gate(store);

    let err = client.push_watched(1, &[]).await.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MigrationBlocked(msg)) if msg.contains("watched")),
        "{err:?}"
    );
}

#[tokio::test]
async fn corrupt_progress_payload_refuses_pushes() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    store
        .put(&watch_progress_payload_key(1), "{not json")
        .await
        .unwrap();
    let client = client_with_gate(store);

    for err in [
        client.push_progress(1, &[]).await.unwrap_err(),
        client.push_watched(1, &[]).await.unwrap_err(),
    ] {
        assert!(
            matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MigrationBlocked(msg)) if msg.contains("progress")),
            "{err:?}"
        );
    }
}

#[tokio::test]
async fn readable_payloads_pass_gate_and_corruption_is_profile_scoped() {
    // Positive control without touching the network: with readable
    // payloads the push proceeds past the gate to the secret-marker
    // scan, which refuses the probe item before any RPC.
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    store.put(&watched_payload_key(1), "{}").await.unwrap();
    store
        .put(&watch_progress_payload_key(1), "{}")
        .await
        .unwrap();
    store
        .put(&watched_payload_key(2), "{not json")
        .await
        .unwrap();
    let client = client_with_gate(store);

    let probe = ruvio_models::WatchedItem {
        extra: std::collections::BTreeMap::from([(
            "probe".to_string(),
            serde_json::json!("__ruvio_secret__:endpoint#api_key"),
        )]),
        ..Default::default()
    };
    let err = client.push_watched(1, &[probe]).await.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::SecretMarkerLeak)),
        "readable profile-1 payloads must pass the gate: {err:?}"
    );
    assert!(!err.to_string().contains("__ruvio_secret__"), "{err}");

    // Profile 2's corruption blocks profile 2 only.
    let err = client.push_watched(2, &[]).await.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MigrationBlocked(msg)) if msg.contains("watched")),
        "{err:?}"
    );
}
