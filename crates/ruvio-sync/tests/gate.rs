//! G1 gate at the sync boundary: incomplete/failed migration state
//! refuses every push with the typed [`SyncError::MigrationBlocked`]
//! before any network call. The Supabase client here points at the
//! default backend config but is never reached — the gate returns
//! first — so these tests are fully offline.

use std::sync::Arc;

use ruvio_config::RuntimeConfigs;
use ruvio_net::HttpCore;
use ruvio_storage::{
    write_migration_state, MemoryStore, MigrationState,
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
