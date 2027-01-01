//! G1 gate at the sync boundary: incomplete/failed migration state
//! refuses every push with the typed [`SyncError::MigrationBlocked`]
//! before any network call. The Supabase client here points at the
//! default backend config but is never reached — the gate returns
//! first — so these tests are fully offline.

use std::sync::Arc;

use ruvio_addons::sync::AddonRow;
use ruvio_addons::AddonSyncTransport;
use ruvio_config::{RuntimeConfigs, ServerCapabilities, ServerConfiguration};
use ruvio_net::HttpCore;
use ruvio_library::{
    library_payload_key, watch_progress_payload_key, watched_payload_key,
    MAX_RESTORABLE_WATCHED_PAYLOAD_CHARS,
};
use ruvio_storage::{
    write_migration_state, KeyValueStore, MemoryStore, MigrationState,
};
use ruvio_supabase::SupabaseClient;
use ruvio_sync::{decode_addon_rows, SupabaseAddonSyncTransport, SupabaseSyncClient, SyncError};

fn client_with_gate(store: Arc<MemoryStore>) -> SupabaseSyncClient {
    let configs = RuntimeConfigs::from_env();
    let http = HttpCore::new(configs.official_configuration(), "ruvio-gate-test".to_string())
        .expect("http core");
    let supabase = SupabaseClient::new(http);
    SupabaseSyncClient::new(supabase).with_migration_store(store)
}

/// Client pointed at a closed local port: connection-refused is
/// immediate and deterministic offline, letting gate-open tests
/// prove an RPC/select was attempted without real network.
fn client_at_closed_port(store: Arc<MemoryStore>) -> SupabaseSyncClient {
    let config = ServerConfiguration {
        backend_url: "http://127.0.0.1:1".to_string(),
        publishable_key: "test-key".to_string(),
        capabilities: ServerCapabilities {
            email_password_auth: true,
            tv_login: false,
            watch_party: false,
        },
        is_custom: true,
        discovery_url: None,
        fallback_backend_url: None,
    };
    let http = HttpCore::new(config, "ruvio-gate-test".to_string()).expect("http core");
    SupabaseSyncClient::new(SupabaseClient::new(http)).with_migration_store(store)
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
    // Phase 4 audit: media-server push is disabled pending payload
    // parity; PushDisabled is reached only after the gate passes
    // and still precedes any RPC (marker scan resumes on re-enable).
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::PushDisabled("sync_push_media_servers"))),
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
        Some(SyncError::PushDisabled("sync_push_collections"))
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
    // PushDisabled is only reached after gate + readable asserts
    // pass (Phase 4 audit), so this still proves the gate opened.
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::PushDisabled("sync_push_watched_items"))),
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

// ---------- Step 5: unreadable library payload refuses library pushes ----------
//
// Same post-restart shape as Part A: the store is seeded raw, no
// repository ever loads the payload, and a fresh client must
// refuse library push/delete with nothing sent. The refusal is
// scoped to the library entry points.

fn marker_item<T>() -> T
where
    T: Default + FromMarkerProbe,
{
    T::from_marker_probe()
}

trait FromMarkerProbe {
    fn from_marker_probe() -> Self;
}

impl FromMarkerProbe for ruvio_models::LibraryItem {
    fn from_marker_probe() -> Self {
        ruvio_models::LibraryItem {
            extra: std::collections::BTreeMap::from([(
                "probe".to_string(),
                serde_json::json!("__ruvio_secret__:endpoint#api_key"),
            )]),
            ..Default::default()
        }
    }
}

impl FromMarkerProbe for ruvio_models::WatchedItem {
    fn from_marker_probe() -> Self {
        ruvio_models::WatchedItem {
            extra: std::collections::BTreeMap::from([(
                "probe".to_string(),
                serde_json::json!("__ruvio_secret__:endpoint#api_key"),
            )]),
            ..Default::default()
        }
    }
}

impl FromMarkerProbe for ruvio_models::WatchProgressEntry {
    fn from_marker_probe() -> Self {
        ruvio_models::WatchProgressEntry {
            extra: std::collections::BTreeMap::from([(
                "probe".to_string(),
                serde_json::json!("__ruvio_secret__:endpoint#api_key"),
            )]),
            ..Default::default()
        }
    }
}

#[tokio::test]
async fn corrupt_library_payload_refuses_library_pushes_before_any_load() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    store
        .put(&library_payload_key(1), "{not json")
        .await
        .unwrap();
    let client = client_with_gate(store);

    for err in [
        client.push_library_items(1, &[]).await.unwrap_err(),
        client
            .delete_library_items(1, &["movie:tt1".to_string()])
            .await
            .unwrap_err(),
    ] {
        assert!(
            matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MigrationBlocked(msg)) if msg.contains("library")),
            "{err:?}"
        );
    }
}

#[tokio::test]
async fn corrupt_library_payload_does_not_block_watched_or_progress_pushes() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    store
        .put(&library_payload_key(1), "{not json")
        .await
        .unwrap();
    let client = client_with_gate(store);

    // Watched/progress entry points are unaffected by library
    // corruption: the probe passes the gate to the secret-marker
    // scan, which refuses it before any RPC.
    let err = client
        .push_watched(1, &[marker_item::<ruvio_models::WatchedItem>()])
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::PushDisabled("sync_push_watched_items"))),
        "library corruption must not block watched pushes: {err:?}"
    );
    let err = client
        .push_progress(1, &[marker_item::<ruvio_models::WatchProgressEntry>()])
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::PushDisabled("sync_push_watch_progress"))),
        "library corruption must not block progress pushes: {err:?}"
    );
}

#[tokio::test]
async fn readable_library_payload_passes_gate_and_corruption_is_profile_scoped() {
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    store.put(&library_payload_key(1), "{}").await.unwrap();
    store
        .put(&library_payload_key(2), "{not json")
        .await
        .unwrap();
    let client = client_with_gate(store);

    // Positive control: readable profile-1 payload passes the gate
    // to the secret-marker scan (probe item refused pre-network).
    let err = client
        .push_library_items(1, &[marker_item::<ruvio_models::LibraryItem>()])
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::PushDisabled("sync_push_library_items"))),
        "readable profile-1 library payload must pass the gate: {err:?}"
    );
    assert!(!err.to_string().contains("__ruvio_secret__"), "{err}");

    // Profile 2's corruption blocks profile 2 only.
    let err = client.push_library_items(2, &[]).await.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MigrationBlocked(msg)) if msg.contains("library")),
        "{err:?}"
    );

    // Blank payload is readable (loads as empty).
    let store2 = Arc::new(MemoryStore::new());
    write_migration_state(store2.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    store2.put(&library_payload_key(1), "  ").await.unwrap();
    let client2 = client_with_gate(store2);
    let err = client2
        .push_library_items(1, &[marker_item::<ruvio_models::LibraryItem>()])
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::PushDisabled("sync_push_library_items"))),
        "blank library payload must pass the gate: {err:?}"
    );
}

// ---------- Phase 4 step 7: addon push enabled behind the gate ----------

#[tokio::test]
async fn push_addons_gate_precedes_rpc_and_enabled_push_attempts_it() {
    // Incomplete migration still blocks first (gate precedence).
    // (Absent state passes the gate by design — NotStarted with no
    // legacy data — so write an explicit Incomplete state.)
    let store = Arc::new(MemoryStore::new());
    write_migration_state(
        store.as_ref(),
        &MigrationState::Incomplete {
            pending: vec!["nuvio_library".to_string()],
        },
    )
    .await
    .unwrap();
    let client = client_with_gate(store.clone());
    let err = SupabaseAddonSyncTransport::new(client)
        .push_rows(1, &[])
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::MigrationBlocked(_))),
        "gate must precede any push attempt: {err:?}"
    );

    // Gate open (step 7 enabled the AddonRow-shaped push at
    // this layer, reachable only through the transport):
    // the RPC is attempted — against a closed port it fails
    // as an untyped transport error naming the RPC, proving
    // the gate passed and no PushDisabled fires. (The app
    // still wires the disabled transport; see its docs.)
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    let client = client_at_closed_port(store);
    let row = AddonRow {
        url: "https://a.example/manifest.json".to_string(),
        name: Some("A".to_string()),
        enabled: true,
        sort_order: 7,
    };
    let err = SupabaseAddonSyncTransport::new(client)
        .push_rows(1, &[row])
        .await
        .unwrap_err();
    assert!(
        err.downcast_ref::<SyncError>().is_none(),
        "enabled push must not fail with a typed SyncError: {err:?}"
    );
    assert!(
        err.to_string().contains("sync_push_addons"),
        "RPC must be attempted by name: {err}"
    );
}

#[tokio::test]
async fn pull_addons_attempts_select_when_enabled() {
    // Step 7: addon pull is enabled (ungated, §3.4) at this
    // layer; a closed-port backend surfaces the select attempt.
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    let client = client_at_closed_port(store);
    let err = SupabaseAddonSyncTransport::new(client)
        .pull_rows(1)
        .await
        .unwrap_err();
    assert!(
        err.downcast_ref::<SyncError>().is_none(),
        "enabled pull must not fail with a typed SyncError: {err:?}"
    );
    assert!(
        err.to_string().contains("select addons failed"),
        "select must be attempted: {err}"
    );
}

#[test]
fn decode_addon_rows_matches_kotlin_row_shape() {
    let value = serde_json::json!([
        {"url": "https://a.example/manifest.json", "name": "Custom", "enabled": false, "sort_order": 3, "future_column": 1},
        {"url": "https://b.example/manifest.json"}
    ]);
    let rows = decode_addon_rows(&value).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].url, "https://a.example/manifest.json");
    assert_eq!(rows[0].name.as_deref(), Some("Custom"));
    assert!(!rows[0].enabled);
    assert_eq!(rows[0].sort_order, 3);
    assert_eq!(rows[1].name, None);
    assert!(rows[1].enabled, "Kotlin default enabled=true");
    assert!(decode_addon_rows(&serde_json::json!([{"url": 42}])).is_err());
}

// ---------- Phase 4 pre-step 2: pulls + engine disabled (RB-3) ----------

async fn expect_sync_disabled<T: std::fmt::Debug>(res: anyhow::Result<T>, domain: &str) {
    let err = res.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::SyncDisabled(d)) if *d == domain),
        "expected SyncDisabled({domain}), got {err:?}"
    );
}

#[tokio::test]
async fn pulls_are_disabled_with_typed_error_before_network() {
    // Gate open (migration complete): every pull/cursor entry
    // point refuses with the typed disabled error before any RPC
    // (the default backend is unreachable; a network attempt
    // would surface a transport error instead).
    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    let client = client_with_gate(store);

    expect_sync_disabled(client.pull_library(1, 10, 0).await, "sync_pull_library").await;
    expect_sync_disabled(client.library_delta_cursor(1).await, "sync_get_library_delta_cursor").await;
    expect_sync_disabled(client.pull_library_delta(1, 0, 10).await, "sync_pull_library_delta").await;
    expect_sync_disabled(client.watched_delta_cursor(1).await, "sync_get_watched_items_delta_cursor").await;
    expect_sync_disabled(client.pull_watched_delta(1, 0, 10).await, "sync_pull_watched_items_delta").await;
    expect_sync_disabled(client.pull_watched(1, 1, 10).await, "sync_pull_watched_items").await;
    expect_sync_disabled(client.progress_delta_cursor(1).await, "sync_get_watch_progress_delta_cursor").await;
    expect_sync_disabled(client.pull_progress_delta(1, 0, 10).await, "sync_pull_watch_progress_delta").await;
    expect_sync_disabled(client.pull_progress(1, None, 10).await, "sync_pull_watch_progress").await;
    // pull_addons is enabled since step 7 (see
    // pull_addons_attempts_select_when_enabled).
    expect_sync_disabled(client.pull_collections(1).await, "sync_pull_collections").await;
    expect_sync_disabled(client.pull_calendar_series(1, None).await, "sync_pull_calendar_series").await;
    expect_sync_disabled(client.pull_media_servers(1).await, "sync_pull_media_servers").await;
    expect_sync_disabled(client.pull_provider_credentials(1).await, "sync_pull_provider_credentials").await;
    expect_sync_disabled(client.pull_home_catalog_settings(1).await, "sync_pull_home_catalog_settings").await;
}

#[tokio::test]
async fn sync_all_is_disabled_and_local_data_stays_unchanged() {
    use ruvio_sync::engine::SyncCursors;
    use ruvio_sync::SyncOrchestrator;

    let store = Arc::new(MemoryStore::new());
    write_migration_state(store.as_ref(), &MigrationState::Complete)
        .await
        .unwrap();
    let orchestrator = SyncOrchestrator::new(client_with_gate(store));

    let library = vec![ruvio_models::LibraryItem::default()];
    let watched = vec![ruvio_models::WatchedItem::default()];
    let progress = vec![ruvio_models::WatchProgressEntry::default()];
    let before = (library.clone(), watched.clone(), progress.clone());

    let err = orchestrator
        .sync_all(1, &library, &watched, &progress, SyncCursors::default())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err.downcast_ref::<SyncError>(),
            Some(SyncError::SyncDisabled("sync_all"))
        ),
        "sync_all must refuse before any pull/merge/write: {err:?}"
    );

    // Local data is untouched: the engine returns no merged state
    // and the caller's slices are exactly as passed in.
    assert_eq!(library, before.0);
    assert_eq!(watched, before.1);
    assert_eq!(progress, before.2);
}
