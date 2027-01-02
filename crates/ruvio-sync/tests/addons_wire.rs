//! Phase 6a addon-sync wire shapes: `SupabaseAddonSyncTransport`
//! pull (PostgREST select with exact count) and push
//! (`sync_push_addons` RPC with reindexed sort order + origin
//! client id) against a loopback server speaking canned PostgREST,
//! plus the G1 migration gate refusing a push before any network
//! call. The manager's pull -> merge -> push logic itself is
//! covered in `ruvio-addons` against a fake transport; this file
//! pins the wire contract the manager relies on.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruvio_addons::sync::AddonRow;
use ruvio_addons::AddonSyncTransport;
use ruvio_config::{ServerCapabilities, ServerConfiguration};
use ruvio_net::HttpCore;
use ruvio_storage::{write_migration_state, MemoryStore, MigrationState};
use ruvio_supabase::SupabaseClient;
use ruvio_sync::{SupabaseAddonSyncTransport, SupabaseSyncClient};

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    body: String,
}

/// Loopback HTTP/1.1 server on a std thread. `handler` returns
/// (status, extra response headers, body).
fn spawn_server<F>(handler: F) -> (u16, Arc<Mutex<Vec<Recorded>>>)
where
    F: Fn(&Recorded) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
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
            let body = text
                .splitn(2, "\r\n\r\n")
                .nth(1)
                .unwrap_or_default()
                .to_string();
            let req = Recorded { method, path, body };
            sink.lock().expect("lock").push(req.clone());
            let (status, headers, payload) = handler(&req);
            let reason = match status {
                200 => "OK",
                400 => "Bad Request",
                401 => "Unauthorized",
                _ => "Error",
            };
            let mut response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                payload.len()
            );
            for (name, value) in headers {
                response.push_str(&format!("{name}: {value}\r\n"));
            }
            response.push_str(&format!("\r\n{payload}"));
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
            lower
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse().ok())
        })
        .unwrap_or(0);
    body.len() >= content_length
}

fn transport_at(port: u16, store: Arc<MemoryStore>) -> SupabaseAddonSyncTransport {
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
    let http = HttpCore::new(config, "ruvio-addons-wire-test".to_string()).expect("http core");
    let client = SupabaseSyncClient::with_origin_client_id(
        SupabaseClient::new(http),
        "client-xyz".to_string(),
    )
    .with_migration_store(store);
    SupabaseAddonSyncTransport::new(client)
}

const ROWS_JSON: &str = r#"[{"url":"https://a.example/manifest.json","name":"A","enabled":true,"sort_order":5},{"url":"https://b.example/manifest.json","name":null,"enabled":false,"sort_order":9}]"#;

#[tokio::test]
async fn pull_decodes_rows_and_exact_count() {
    let (port, recorded) = spawn_server(|_req| {
        (
            200,
            vec![("Content-Range".to_string(), "0-1/2".to_string())],
            ROWS_JSON.to_string(),
        )
    });
    let transport = transport_at(port, Arc::new(MemoryStore::new()));

    let (rows, total) = transport.pull_rows(7).await.expect("pull succeeds");

    assert_eq!(total, Some(2));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].url, "https://a.example/manifest.json");
    assert_eq!(rows[0].name.as_deref(), Some("A"));
    assert!(rows[0].enabled);
    assert_eq!(rows[0].sort_order, 5);
    assert_eq!(rows[1].name, None);
    assert!(!rows[1].enabled);

    let reqs = recorded.lock().expect("lock");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "GET");
    assert!(
        reqs[0].path.contains("/rest/v1/addons"),
        "path: {}",
        reqs[0].path
    );
    assert!(
        reqs[0].path.contains("profile_id=eq.7"),
        "path: {}",
        reqs[0].path
    );
    assert!(
        reqs[0].path.contains("order=sort_order.asc"),
        "path: {}",
        reqs[0].path
    );
}

#[tokio::test]
async fn push_sends_full_replace_rpc_with_reindexed_rows_and_origin() {
    let (port, recorded) = spawn_server(|_req| (200, Vec::new(), "{}".to_string()));
    let transport = transport_at(port, Arc::new(MemoryStore::new()));
    let rows = vec![
        AddonRow {
            url: "https://a.example/manifest.json".to_string(),
            name: Some("A".to_string()),
            enabled: true,
            sort_order: 5,
        },
        AddonRow {
            url: "https://b.example/manifest.json".to_string(),
            name: None,
            enabled: false,
            sort_order: 9,
        },
    ];

    transport.push_rows(7, &rows).await.expect("push succeeds");

    let reqs = recorded.lock().expect("lock");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "POST");
    assert!(
        reqs[0].path.contains("/rest/v1/rpc/sync_push_addons"),
        "path: {}",
        reqs[0].path
    );
    let body: serde_json::Value =
        serde_json::from_str(&reqs[0].body).expect("rpc body is json");
    assert_eq!(body["p_profile_id"], 7);
    assert_eq!(body["p_origin_client_id"], "client-xyz");
    let sent = body["p_addons"].as_array().expect("p_addons array");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["url"], "https://a.example/manifest.json");
    assert_eq!(sent[0]["sort_order"], 0);
    assert_eq!(sent[1]["url"], "https://b.example/manifest.json");
    assert_eq!(sent[1]["sort_order"], 1);
    assert_eq!(sent[1]["enabled"], false);
}

#[tokio::test]
async fn incomplete_migration_blocks_push_before_any_network_call() {
    let (port, recorded) = spawn_server(|_req| (200, Vec::new(), "{}".to_string()));
    let store = Arc::new(MemoryStore::new());
    write_migration_state(
        store.as_ref(),
        &MigrationState::Incomplete {
            pending: vec!["addons".to_string()],
        },
    )
    .await
    .expect("write migration state");
    let transport = transport_at(port, store);

    let err = transport
        .push_rows(7, &[])
        .await
        .expect_err("push must be blocked by the migration gate");
    let text = format!("{err:#}");
    assert!(text.contains("migration"), "expected gate error: {text}");
    assert!(
        recorded.lock().expect("lock").is_empty(),
        "gate must refuse before any network call"
    );
}
