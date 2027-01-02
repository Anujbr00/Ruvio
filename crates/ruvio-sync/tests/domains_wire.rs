//! Phase 6b domain wire parity: library / watched / progress
//! client shapes against a loopback server speaking canned Kotlin
//! adapter payloads, plus one `SyncOrchestrator::sync_all`
//! end-to-end run (delta apply + push selection + cursor rules).
//! Fixtures mirror the Kotlin DTOs field-by-field
//! (SupabaseLibrarySyncAdapter, SupabaseWatchedSyncAdapter,
//! SupabaseProgressSyncAdapter, home catalog settings service).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruvio_config::{ServerCapabilities, ServerConfiguration};
use ruvio_models::{
    LibraryItem, LibrarySyncKey, PosterShape, TrackingListStatus, WatchedItem,
    WatchProgressEntry,
};
use ruvio_net::HttpCore;
use ruvio_storage::MemoryStore;
use ruvio_supabase::SupabaseClient;
use ruvio_sync::engine::{SyncCursors, SyncOrchestrator};
use ruvio_sync::SupabaseSyncClient;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    body: String,
}

fn spawn_server<F>(handler: F) -> (u16, Arc<Mutex<Vec<Recorded>>>)
where
    F: Fn(&Recorded) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    let recorded: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = recorded.clone();
    let handler = Arc::new(handler);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if request_complete(&buf) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            let mut first = text.splitn(2, "\r\n");
            let request_line = first.next().unwrap_or_default().to_string();
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let path = parts.next().unwrap_or_default().to_string();
            let body = text.splitn(2, "\r\n\r\n").nth(1).unwrap_or_default().to_string();
            let req = Recorded { method, path, body };
            sink.lock().expect("lock").push(req.clone());
            let (status, payload) = handler(&req);
            let reason = match status {
                200 => "OK",
                400 => "Bad Request",
                404 => "Not Found",
                _ => "Error",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (port, recorded)
}

fn request_complete(buf: &[u8]) -> bool {
    let text = String::from_utf8_lossy(buf);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let content_length: usize = head
        .lines()
        .find_map(|l| {
            let lower = l.to_ascii_lowercase();
            lower.strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())
        })
        .unwrap_or(0);
    body.len() >= content_length
}

/// Client with the migration gate attached to an empty store
/// (NotStarted + no legacy data = gate open, as on a fresh install).
fn client_at(port: u16) -> SupabaseSyncClient {
    let config = ServerConfiguration {
        backend_url: format!("http://127.0.0.1:{port}"),
        publishable_key: "test-anon-key".to_string(),
        capabilities: ServerCapabilities {
            email_password_auth: true,
            tv_login: false,
            watch_party: false,
        },
        is_custom: true,
        discovery_url: None,
        fallback_backend_url: None,
    };
    let http = HttpCore::new(config, "ruvio-domains-wire-test".to_string()).expect("http core");
    SupabaseSyncClient::with_origin_client_id(SupabaseClient::new(http), "client-xyz".into())
        .with_migration_store(Arc::new(MemoryStore::new()))
}

fn body_json(req: &Recorded) -> serde_json::Value {
    serde_json::from_str(&req.body).expect("request body is json")
}

// ---------------- Library ----------------

fn library_item(id: &str) -> LibraryItem {
    LibraryItem {
        id: id.to_string(),
        media_type: "movie".to_string(),
        name: format!("Name {id}"),
        saved_at_epoch_ms: 1234,
        ..Default::default()
    }
}

#[tokio::test]
async fn library_push_maps_sync_item_and_batches_at_500() {
    let (port, recorded) = spawn_server(|_req| (200, "{}".to_string()));
    let client = client_at(port);

    let mut first = library_item("tt1");
    first.poster = Some("https://img/p.jpg".to_string());
    first.banner = Some("https://img/b.jpg".to_string());
    first.poster_shape = PosterShape::Square;
    first.imdb_rating = Some("8.5".to_string());
    first.genres = vec!["Drama".to_string()];
    first.status = Some(TrackingListStatus::Watching);
    first.status_updated_at_epoch_ms = 777;
    let mut second = library_item("tt2");
    second.imdb_rating = Some("N/A".to_string());
    let mut items = vec![first, second];
    for i in 3..=501 {
        items.push(library_item(&format!("tt{i}")));
    }

    client.push_library_items(7, &items).await.expect("push succeeds");

    let reqs = recorded.lock().expect("lock");
    assert_eq!(reqs.len(), 2, "501 items batch as 500 + 1");
    assert!(reqs[0].path.contains("/rest/v1/rpc/sync_push_library_items"));
    let body0 = body_json(&reqs[0]);
    assert_eq!(body0["p_profile_id"], 7);
    assert_eq!(body0["p_origin_client_id"], "client-xyz");
    let sent = body0["p_items"].as_array().expect("p_items");
    assert_eq!(sent.len(), 500);
    let item0 = &sent[0];
    assert_eq!(item0["content_id"], "tt1");
    assert_eq!(item0["content_type"], "movie");
    assert_eq!(item0["name"], "Name tt1");
    assert_eq!(item0["poster"], "https://img/p.jpg");
    assert_eq!(item0["poster_shape"], "SQUARE");
    assert_eq!(item0["background"], "https://img/b.jpg");
    assert_eq!(item0["imdb_rating"], 8.5);
    assert_eq!(item0["genres"], serde_json::json!(["Drama"]));
    assert_eq!(item0["added_at"], 1234);
    assert_eq!(item0["status"], "watching");
    assert_eq!(item0["status_updated_at"], 777);
    let item1 = &sent[1];
    assert_eq!(item1["imdb_rating"], serde_json::Value::Null);
    assert_eq!(item1["status"], serde_json::Value::Null);
    assert_eq!(item1["status_updated_at"], serde_json::Value::Null);
    assert_eq!(item1["poster_shape"], "POSTER");
    let body1 = body_json(&reqs[1]);
    assert_eq!(body1["p_items"].as_array().expect("p_items").len(), 1);
}

#[tokio::test]
async fn library_delete_sends_key_objects() {
    let (port, recorded) = spawn_server(|_req| (200, "{}".to_string()));
    let client = client_at(port);
    let keys = vec![
        LibrarySyncKey { content_id: "tt1".into(), content_type: "movie".into() },
        LibrarySyncKey { content_id: "tt2".into(), content_type: "series".into() },
    ];
    client.delete_library_items(7, &keys).await.expect("delete succeeds");
    let reqs = recorded.lock().expect("lock");
    let body = body_json(&reqs[0]);
    assert_eq!(
        body["p_keys"],
        serde_json::json!([
            {"content_id": "tt1", "content_type": "movie"},
            {"content_id": "tt2", "content_type": "series"},
        ])
    );
}

#[tokio::test]
async fn library_pull_decodes_kotlin_sync_item_fields() {
    let (port, _recorded) = spawn_server(|_req| {
        (
            200,
            r#"[{"content_id":"tt1","content_type":"series","name":"Show","poster":"p","poster_shape":"LANDSCAPE","background":"bg","logo":null,"description":"d","release_info":"2024","imdb_rating":8.25,"genres":["Drama"],"addon_base_url":"https://a","added_at":4242,"status":"plantowatch","status_updated_at":99}]"#
                .to_string(),
        )
    });
    let client = client_at(port);
    let items = client.pull_library(7, 10, 0).await.expect("pull succeeds");
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.id, "tt1");
    assert_eq!(item.media_type, "series");
    assert_eq!(item.banner.as_deref(), Some("bg"));
    assert_eq!(item.poster_shape, PosterShape::Landscape);
    assert_eq!(item.imdb_rating.as_deref(), Some("8.25"));
    assert_eq!(item.saved_at_epoch_ms, 4242);
    assert_eq!(item.status, Some(TrackingListStatus::PlanToWatch));
    assert_eq!(item.status_updated_at_epoch_ms, 99);
}

#[tokio::test]
async fn library_delta_pull_preserves_operations() {
    let (port, _recorded) = spawn_server(|_req| {
        (
            200,
            r#"[{"event_id":11,"operation":"upsert","content_id":"tt1","content_type":"movie","name":"One","added_at":100},{"event_id":12,"operation":"delete","content_id":"tt2","content_type":"movie","name":"","added_at":0}]"#
                .to_string(),
        )
    });
    let client = client_at(port);
    let events = client.pull_library_delta(7, 10, 500).await.expect("delta succeeds");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event_id, 11);
    assert_eq!(events[0].operation, "upsert");
    assert_eq!(events[0].item.id, "tt1");
    assert_eq!(events[1].operation, "delete");
    assert_eq!(events[1].item.id, "tt2");
}

// ---------------- Watched ----------------

fn watched_item(id: &str, marked_at: i64) -> WatchedItem {
    WatchedItem {
        id: id.to_string(),
        media_type: "movie".to_string(),
        name: format!("Title {id}"),
        marked_at_epoch_ms: marked_at,
        ..Default::default()
    }
}

#[tokio::test]
async fn watched_push_normalizes_compact_timestamps() {
    let (port, recorded) = spawn_server(|_req| (200, "{}".to_string()));
    let client = client_at(port);
    let mut compact = watched_item("tt1", 20_240_102_030_405); // 2024-01-02 03:04:05 compact
    compact.season = Some(1);
    compact.episode = Some(2);
    let plain = watched_item("tt2", 1_700_000_000_000);
    client.push_watched(7, &[compact, plain]).await.expect("push succeeds");
    let reqs = recorded.lock().expect("lock");
    let body = body_json(&reqs[0]);
    let sent = body["p_items"].as_array().expect("p_items");
    assert_eq!(sent[0]["content_id"], "tt1");
    assert_eq!(sent[0]["content_type"], "movie");
    assert_eq!(sent[0]["title"], "Title tt1");
    assert_eq!(sent[0]["season"], 1);
    assert_eq!(sent[0]["episode"], 2);
    assert_eq!(sent[0]["watched_at"], 1_704_164_645_000_i64);
    assert_eq!(sent[1]["watched_at"], 1_700_000_000_000_i64);
    assert_eq!(sent[1]["season"], serde_json::Value::Null);
}

#[tokio::test]
async fn watched_pull_normalizes_and_delete_sends_key_objects() {
    let (port, recorded) = spawn_server(|req| {
        if req.path.contains("sync_pull_watched_items") {
            (
                200,
                r#"[{"content_id":"tt1","content_type":"series","title":"Show","season":3,"episode":4,"watched_at":20240102030405}]"#
                    .to_string(),
            )
        } else {
            (200, "{}".to_string())
        }
    });
    let client = client_at(port);
    let items = client.pull_watched(7, 1, 10).await.expect("pull succeeds");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].marked_at_epoch_ms, 1_704_164_645_000_i64);
    assert_eq!(items[0].season, Some(3));

    let mut item = watched_item("tt1", 5);
    item.season = Some(3);
    item.episode = Some(4);
    client.delete_watched(7, &[item, watched_item("tt9", 5)]).await.expect("delete succeeds");
    let reqs = recorded.lock().expect("lock");
    let del = reqs.iter().find(|r| r.path.contains("sync_delete_watched_items")).expect("delete rpc");
    let body = body_json(del);
    assert_eq!(
        body["p_keys"],
        serde_json::json!([
            {"content_id": "tt1", "season": 3, "episode": 4},
            {"content_id": "tt9", "season": null, "episode": null},
        ])
    );
}

// ---------------- Progress ----------------

fn progress_entry(parent: &str) -> WatchProgressEntry {
    WatchProgressEntry {
        content_type: "series".to_string(),
        parent_meta_id: parent.to_string(),
        parent_meta_type: "series".to_string(),
        video_id: format!("{parent}-vid"),
        title: parent.to_string(),
        season_number: Some(1),
        episode_number: Some(2),
        last_position_ms: 111,
        duration_ms: 222,
        last_updated_epoch_ms: 333,
        ..Default::default()
    }
}

#[tokio::test]
async fn progress_push_maps_sync_entry_with_resolved_key() {
    let (port, recorded) = spawn_server(|_req| (200, "{}".to_string()));
    let client = client_at(port);
    let mut built = progress_entry("tt1");
    let mut opaque = progress_entry("tt2");
    opaque.progress_key = Some("opaque-key".to_string());
    opaque.season_number = None;
    opaque.episode_number = None;
    client.push_progress(7, &[built.clone(), opaque]).await.expect("push succeeds");
    let _ = &mut built;
    let reqs = recorded.lock().expect("lock");
    let body = body_json(&reqs[0]);
    let sent = body["p_entries"].as_array().expect("p_entries");
    assert_eq!(sent[0]["content_id"], "tt1");
    assert_eq!(sent[0]["content_type"], "series");
    assert_eq!(sent[0]["video_id"], "tt1-vid");
    assert_eq!(sent[0]["season"], 1);
    assert_eq!(sent[0]["episode"], 2);
    assert_eq!(sent[0]["position"], 111);
    assert_eq!(sent[0]["duration"], 222);
    assert_eq!(sent[0]["last_watched"], 333);
    assert_eq!(sent[0]["progress_key"], "tt1_s1e2");
    assert_eq!(sent[1]["progress_key"], "opaque-key");
    assert_eq!(sent[1]["season"], serde_json::Value::Null);
}

#[tokio::test]
async fn progress_delete_resolves_keys_and_pull_omits_null_params() {
    let (port, recorded) = spawn_server(|req| {
        if req.path.contains("sync_pull_watch_progress") {
            (
                200,
                r#"[{"content_id":"tt1","content_type":"series","video_id":"v1","season":1,"episode":2,"position":100,"duration":200,"last_watched":300,"progress_key":"k1"}]"#
                    .to_string(),
            )
        } else {
            (200, "{}".to_string())
        }
    });
    let client = client_at(port);
    let records = client.pull_progress(7, None, None).await.expect("pull succeeds");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].content_id, "tt1");
    assert_eq!(records[0].position, 100);
    assert_eq!(records[0].last_watched, 300);
    assert_eq!(records[0].progress_key, "k1");

    let mut e = progress_entry("tt1");
    e.progress_key = Some("  ".to_string()); // blank -> resolved build key
    client.delete_progress(7, &[e]).await.expect("delete succeeds");

    let reqs = recorded.lock().expect("lock");
    let pull = reqs.iter().find(|r| r.path.contains("sync_pull_watch_progress")).expect("pull rpc");
    let pull_body = body_json(pull);
    assert!(pull_body.get("p_limit").is_none(), "null limit omitted: {pull_body}");
    assert!(pull_body.get("p_since_last_watched").is_none());
    let del = reqs.iter().find(|r| r.path.contains("sync_delete_watch_progress")).expect("delete rpc");
    assert_eq!(body_json(del)["p_keys"], serde_json::json!(["tt1_s1e2"]));
}

// ---------------- Raw-value domains ----------------

#[tokio::test]
async fn home_catalog_push_sends_platform_param() {
    let (port, recorded) = spawn_server(|_req| (200, "{}".to_string()));
    let client = client_at(port);
    client
        .push_home_catalog_settings(7, serde_json::json!({"rows": []}))
        .await
        .expect("push succeeds");
    let reqs = recorded.lock().expect("lock");
    let body = body_json(&reqs[0]);
    assert_eq!(body["p_profile_id"], 7);
    assert_eq!(body["p_platform"], "home_catalog_shared");
    assert_eq!(body["p_settings_json"], serde_json::json!({"rows": []}));
    assert_eq!(body["p_origin_client_id"], "client-xyz");
}

#[tokio::test]
async fn raw_pulls_pass_params_through() {
    let (port, recorded) = spawn_server(|_req| (200, r#"{"ok":true}"#.to_string()));
    let client = client_at(port);
    let collections = client.pull_collections(7).await.expect("collections pull");
    assert_eq!(collections["ok"], true);
    let calendar = client.pull_calendar_series(7, Some("2024-01-01")).await.expect("calendar pull");
    assert_eq!(calendar["ok"], true);
    let reqs = recorded.lock().expect("lock");
    let body = body_json(reqs.iter().find(|r| r.path.contains("calendar")).expect("calendar rpc"));
    assert_eq!(body["p_since"], "2024-01-01");
}

// ---------------- Engine end-to-end ----------------

#[tokio::test]
async fn sync_all_applies_deltas_pushes_local_winners_and_advances_cursors() {
    let (port, recorded) = spawn_server(|req| {
        if req.path.contains("sync_pull_library_delta") {
            (
                200,
                r#"[{"event_id":11,"operation":"upsert","content_id":"tt-new","content_type":"movie","name":"New","added_at":50},{"event_id":12,"operation":"delete","content_id":"tt-del","content_type":"movie","name":"","added_at":0}]"#
                    .to_string(),
            )
        } else if req.path.contains("sync_pull_watched_items_delta") {
            (
                200,
                r#"[{"event_id":21,"operation":"upsert","content_id":"ttW","content_type":"movie","title":"Remote Title","season":null,"episode":null,"watched_at":2000}]"#
                    .to_string(),
            )
        } else if req.path.contains("sync_pull_watch_progress_delta") {
            (
                200,
                r#"[{"event_id":31,"operation":"upsert","progress_key":"key-1","content_id":"ttP","content_type":"movie","video_id":"vP","season":null,"episode":null,"position":5000,"duration":60000,"last_watched":2000}]"#
                    .to_string(),
            )
        } else if req.path.contains("sync_push_") {
            (200, "{}".to_string())
        } else {
            (404, r#"{"unexpected":true}"#.to_string())
        }
    });
    let client = client_at(port);
    let orchestrator = SyncOrchestrator::new(client);

    let local_library = vec![
        LibraryItem { id: "tt-del".into(), media_type: "movie".into(), name: "Del".into(), saved_at_epoch_ms: 100, ..Default::default() },
        LibraryItem { id: "tt-keep".into(), media_type: "movie".into(), name: "Keep".into(), saved_at_epoch_ms: 100, ..Default::default() },
    ];
    let local_watched = vec![WatchedItem {
        id: "ttW".into(),
        media_type: "movie".into(),
        name: "Local Title".into(),
        marked_at_epoch_ms: 1000,
        ..Default::default()
    }];
    let local_progress = vec![WatchProgressEntry {
        content_type: "movie".into(),
        parent_meta_id: "ttP".into(),
        parent_meta_type: "movie".into(),
        video_id: "vP".into(),
        title: "Local Title".into(),
        last_position_ms: 1000,
        duration_ms: 60000,
        last_updated_epoch_ms: 1000,
        // Row was synced before under the server's opaque key; the
        // delta event resolves to the same key.
        progress_key: Some("key-1".to_string()),
        ..Default::default()
    }];

    let (report, merged, cursors) = orchestrator
        .sync_all(1, &local_library, &local_watched, &local_progress, SyncCursors { library: 10, watched: 20, progress: 30 })
        .await
        .expect("sync_all succeeds");

    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
    // Library: tt-del removed by delta, tt-new upserted, tt-keep kept.
    let lib_ids: Vec<&str> = merged.library.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(lib_ids, vec!["tt-keep", "tt-new"]);
    assert_eq!(report.library_pulled, 2);
    // Only tt-keep is a local winner (tt-del must not resurrect).
    assert_eq!(report.library_pushed, 1);
    // Watched: remote newer wins; nothing pushed.
    assert_eq!(merged.watched.len(), 1);
    assert_eq!(merged.watched[0].name, "Remote Title");
    assert_eq!(merged.watched[0].marked_at_epoch_ms, 2000);
    assert_eq!(report.watched_pushed, 0);
    // Progress: remote newer wins, cached title preserved, server key kept.
    assert_eq!(merged.progress.len(), 1);
    assert_eq!(merged.progress[0].last_position_ms, 5000);
    assert_eq!(merged.progress[0].title, "Local Title");
    assert_eq!(merged.progress[0].progress_key.as_deref(), Some("key-1"));
    assert_eq!(report.progress_pushed, 0);
    // Cursors advanced to max applied event ids.
    assert_eq!(cursors, SyncCursors { library: 12, watched: 21, progress: 31 });

    let reqs = recorded.lock().expect("lock");
    let pushes: Vec<&Recorded> = reqs.iter().filter(|r| r.path.contains("sync_push_")).collect();
    assert_eq!(pushes.len(), 1, "only the library local winner is pushed: {pushes:?}");
    let body = body_json(pushes[0]);
    assert_eq!(body["p_items"].as_array().expect("p_items").len(), 1);
    assert_eq!(body["p_items"][0]["content_id"], "tt-keep");
}
