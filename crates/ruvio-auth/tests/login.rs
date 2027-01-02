//! Phase 6 login path: GoTrue email/password sign-in, refresh,
//! retrieve-user and sign-out against a loopback HTTP server speaking
//! canned GoTrue wire shapes. Also pins the repository behaviour the
//! app will drive from the login screen: successful sign-in persists
//! the session to secure storage and flips state to Authenticated;
//! failed sign-in / sign-out errors never echo the password or raw
//! response bodies.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruvio_auth::{AuthRepository, AuthState, AuthStorage, GoTrueClient, Session};
use ruvio_config::{ServerCapabilities, ServerConfiguration};
use ruvio_net::HttpCore;
use ruvio_storage::{InMemorySecureStore, MemoryStore};

const SESSION_JSON: &str = r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":3600,"token_type":"bearer","user":{"id":"user-1","email":"a@b.c","app_metadata":{},"user_metadata":{}}}"#;
const USER_JSON: &str = r#"{"id":"user-1","email":"a@b.c","app_metadata":{},"user_metadata":{}}"#;

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    body: String,
}

/// Loopback HTTP/1.1 server on a std thread: serves one canned
/// response per request from `handler`, records every request, and
/// always closes the connection after responding.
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
            let mut lines = text.splitn(2, "\r\n");
            let request_line = lines.next().unwrap_or_default().to_string();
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
            let (status, payload) = handler(&req);
            let reason = match status {
                200 => "OK",
                400 => "Bad Request",
                401 => "Unauthorized",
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
            lower
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse().ok())
        })
        .unwrap_or(0);
    body.len() >= content_length
}

fn loopback_http(port: u16) -> HttpCore {
    let config = ServerConfiguration {
        backend_url: format!("http://127.0.0.1:{port}"),
        publishable_key: "test-anon-key".to_string(),
        capabilities: ServerCapabilities {
            email_password_auth: true,
            tv_login: true,
            watch_party: false,
        },
        is_custom: true,
        discovery_url: None,
        fallback_backend_url: None,
    };
    HttpCore::new(config, "ruvio-auth-login-test".to_string()).expect("http core")
}

fn session_ok(_req: &Recorded) -> (u16, String) {
    (200, SESSION_JSON.to_string())
}

#[tokio::test]
async fn sign_in_email_sends_password_grant_and_returns_session() {
    let (port, recorded) = spawn_server(session_ok);
    let client = GoTrueClient::new(loopback_http(port));

    let session = client
        .sign_in_email("a@b.c", "correct-password")
        .await
        .expect("sign in succeeds");

    assert_eq!(session.access_token, "at-1");
    assert_eq!(session.refresh_token, "rt-1");
    assert_eq!(session.user.expect("user").id, "user-1");
    let reqs = recorded.lock().expect("lock");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "POST");
    assert!(reqs[0].path.contains("grant_type=password"), "path: {}", reqs[0].path);
    assert!(reqs[0].body.contains("\"a@b.c\""), "body: {}", reqs[0].body);
}

#[tokio::test]
async fn repository_sign_in_persists_session_and_authenticates() {
    let (port, _recorded) = spawn_server(session_ok);
    let http = loopback_http(port);
    let storage = Arc::new(AuthStorage::new(
        Arc::new(InMemorySecureStore::default()),
        Arc::new(MemoryStore::new()),
    ));
    let wipe: ruvio_auth::AccountWipeHook =
        Arc::new(|| Box::pin(async move { anyhow::Ok(()) }));
    let repo = AuthRepository::new(http, storage.clone(), wipe);

    repo.sign_in_with_email("a@b.c", "correct-password")
        .await
        .expect("sign in succeeds");

    match repo.state() {
        AuthState::Authenticated { user_id, email, is_anonymous } => {
            assert_eq!(user_id, "user-1");
            assert_eq!(email.as_deref(), Some("a@b.c"));
            assert!(!is_anonymous);
        }
        other => panic!("expected Authenticated, got {other:?}"),
    }
    let stored = storage.load_session().await.expect("session stored");
    assert_eq!(stored.access_token, "at-1");
    let current = repo.current_session().await.expect("current session");
    assert_eq!(current.refresh_token, "rt-1");
}

#[tokio::test]
async fn wrong_password_error_never_echoes_password() {
    let (port, _recorded) = spawn_server(|_req| {
        (
            400,
            r#"{"code":400,"error_code":"invalid_credentials","msg":"Invalid login credentials"}"#
                .to_string(),
        )
    });
    let client = GoTrueClient::new(loopback_http(port));

    let err = client
        .sign_in_email("a@b.c", "hunter2-secret")
        .await
        .expect_err("sign in must fail");
    let text = format!("{err:#}");
    assert!(!text.contains("hunter2-secret"), "password leaked: {text}");
    assert!(!text.contains("a@b.c"), "email leaked: {text}");
    assert!(!text.is_empty());
}

#[tokio::test]
async fn refresh_round_trip_succeeds() {
    let (port, recorded) = spawn_server(session_ok);
    let client = GoTrueClient::new(loopback_http(port));

    let session = client.refresh("rt-1").await.expect("refresh succeeds");
    assert_eq!(session.access_token, "at-1");
    let reqs = recorded.lock().expect("lock");
    assert!(reqs[0].path.contains("grant_type=refresh_token"), "path: {}", reqs[0].path);
    assert!(reqs[0].body.contains("rt-1"), "body: {}", reqs[0].body);
}

#[tokio::test]
async fn retrieve_user_round_trip_succeeds() {
    let (port, _recorded) = spawn_server(|_req| (200, USER_JSON.to_string()));
    let client = GoTrueClient::new(loopback_http(port));

    let user = client
        .retrieve_user(Some("at-1"))
        .await
        .expect("retrieve user succeeds");
    assert_eq!(user.id, "user-1");
    assert_eq!(user.email.as_deref(), Some("a@b.c"));
}

#[tokio::test]
async fn sign_out_remote_error_never_echoes_body() {
    let (port, _recorded) = spawn_server(|_req| {
        (401, "BODY-MARKER-secret-detail".to_string())
    });
    let client = GoTrueClient::new(loopback_http(port));

    let err = client
        .sign_out_remote()
        .await
        .expect_err("sign out must fail");
    let text = format!("{err:#}");
    assert!(!text.contains("BODY-MARKER"), "body leaked: {text}");
    assert!(text.contains("401"), "status expected: {text}");
}

#[tokio::test]
async fn initialize_validates_saved_session() {
    let (port, _recorded) = spawn_server(|_req| (200, USER_JSON.to_string()));
    let http = loopback_http(port);
    let storage = Arc::new(AuthStorage::new(
        Arc::new(InMemorySecureStore::default()),
        Arc::new(MemoryStore::new()),
    ));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    storage
        .save_session(&Session {
            access_token: "at-1".to_string(),
            refresh_token: "rt-1".to_string(),
            expires_in: 3600,
            token_type: "bearer".to_string(),
            user: Some(ruvio_auth::UserInfo {
                id: "user-1".to_string(),
                email: Some("a@b.c".to_string()),
                is_anonymous: false,
                app_metadata: serde_json::Value::Null,
                user_metadata: serde_json::Value::Null,
            }),
            expires_at_epoch_s: now + 3600,
        })
        .await
        .expect("seed session");
    let wipe: ruvio_auth::AccountWipeHook =
        Arc::new(|| Box::pin(async move { anyhow::Ok(()) }));
    let repo = AuthRepository::new(http, storage, wipe);

    repo.initialize().await.expect("initialize succeeds");
    match repo.state() {
        AuthState::Authenticated { user_id, .. } => assert_eq!(user_id, "user-1"),
        other => panic!("expected Authenticated, got {other:?}"),
    }
}
