//! Offline tests for `load_addon_subtitles` + `SubtitleDownloader`
//! (Phase 2 §4): mock transport, loopback server, temp directories.
//! No network beyond 127.0.0.1, no new dev-dependencies.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use ruvio_net::mock_http::{CannedResponse, MockHttpClient};
use ruvio_net::ReqwestHttpClient;
use ruvio_subtitles::{load_addon_subtitles, SubtitleAddonRequest, SubtitleDownloader};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ruvio-offline-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("tempdir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn request(url: &str) -> SubtitleAddonRequest {
    SubtitleAddonRequest {
        url: url.to_string(),
        addon_id: "addon.test".into(),
        addon_name: "Test".into(),
    }
}

fn subs_body(id: &str) -> serde_json::Value {
    json!({"subtitles": [{"id": id, "url": "https://subs.example.com/en.srt", "lang": "EN"}]})
}

#[tokio::test]
async fn loader_success_flattens_in_request_order() {
    let a = "https://a.example.com/subtitles/movie/tt1.json";
    let b = "https://b.example.com/subtitles/movie/tt2.json";
    let mock = MockHttpClient::new();
    mock.get(a, CannedResponse::json(200, &subs_body("a1")));
    mock.get(b, CannedResponse::json(200, &subs_body("b1")));

    let subs = load_addon_subtitles(&[request(a), request(b)], &mock).await;
    let ids: Vec<&str> = subs.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["a1", "b1"]);

    let recorded: Vec<&str> = mock
        .requests()
        .iter()
        .map(|r| r.url.as_str())
        .collect();
    assert_eq!(recorded, [a, b]);
}

#[tokio::test]
async fn loader_http_error_isolates_request() {
    let a = "https://a.example.com/subtitles/movie/tt1.json";
    let b = "https://b.example.com/subtitles/movie/tt2.json";
    let mock = MockHttpClient::new();
    mock.get(a, CannedResponse::text(500, "boom"));
    mock.get(b, CannedResponse::json(200, &subs_body("b1")));

    let subs = load_addon_subtitles(&[request(a), request(b)], &mock).await;
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].id, "b1");
}

#[tokio::test]
async fn loader_malformed_json_and_connect_error_are_empty() {
    let bad = "https://bad.example.com/subtitles/movie/tt1.json";
    let down = "https://down.example.com/subtitles/movie/tt2.json";
    let mock = MockHttpClient::new();
    mock.get(bad, CannedResponse::text(200, "not json{{{"));
    mock.get(down, CannedResponse::connect_error());

    let subs = load_addon_subtitles(&[request(bad), request(down)], &mock).await;
    assert!(subs.is_empty());
}

#[tokio::test]
async fn loader_timeout_is_empty_and_others_still_return() {
    let slow = "https://slow.example.com/subtitles/movie/tt1.json";
    let fast = "https://fast.example.com/subtitles/movie/tt2.json";
    let mock = MockHttpClient::new();
    // Delay exceeds the loader's 10s option; the mock reports Timeout
    // immediately (no real 10s wait).
    mock.get(slow, CannedResponse::json(200, &subs_body("s1")).delay(Duration::from_secs(60)));
    mock.get(fast, CannedResponse::json(200, &subs_body("f1")));

    let subs = load_addon_subtitles(&[request(slow), request(fast)], &mock).await;
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].id, "f1");
}

#[tokio::test]
async fn downloader_bytes_and_http_error() {
    let mock = Arc::new(MockHttpClient::new());
    mock.get(
        "https://cdn.example.com/a.srt",
        CannedResponse::text(200, "cue-bytes"),
    );
    mock.get(
        "https://cdn.example.com/missing.srt",
        CannedResponse::text(404, "nope"),
    );
    let downloader = SubtitleDownloader::with_http(mock);

    let bytes = downloader
        .download("https://cdn.example.com/a.srt")
        .await
        .expect("download");
    assert_eq!(bytes, b"cue-bytes");

    let err = downloader
        .download("https://cdn.example.com/missing.srt")
        .await
        .expect_err("404 must error");
    assert!(err.to_string().contains("404"), "{err}");
}

#[tokio::test]
async fn downloader_to_file_writes_parents_and_overwrites() {
    let tmp = TempDir::new();
    let mock = Arc::new(MockHttpClient::new());
    mock.get(
        "https://cdn.example.com/a.srt",
        CannedResponse::text(200, "fresh"),
    );
    let downloader = SubtitleDownloader::with_http(mock);

    let nested = tmp.path().join("nested/dir/a.srt");
    downloader
        .download_to_file("https://cdn.example.com/a.srt", &nested)
        .await
        .expect("download_to_file");
    assert_eq!(std::fs::read(&nested).expect("read back"), b"fresh");

    // Overwrite replaces content.
    std::fs::write(&nested, b"stale").expect("seed stale");
    downloader
        .download_to_file("https://cdn.example.com/a.srt", &nested)
        .await
        .expect("overwrite");
    assert_eq!(std::fs::read(&nested).expect("read back"), b"fresh");
}

#[tokio::test]
async fn downloader_to_file_error_leaves_no_file() {
    let tmp = TempDir::new();
    let mock = Arc::new(MockHttpClient::new());
    mock.get(
        "https://cdn.example.com/a.srt",
        CannedResponse::text(500, "boom"),
    );
    let downloader = SubtitleDownloader::with_http(mock);

    let dest = tmp.path().join("a.srt");
    let err = downloader
        .download_to_file("https://cdn.example.com/a.srt", &dest)
        .await
        .expect_err("500 must error");
    assert!(err.to_string().contains("500"), "{err}");
    assert!(!dest.exists(), "failed download must not leave a file");
}

/// Hand-rolled one-shot HTTP/1.1 server on loopback: answers the first
/// connection with subtitle JSON, the second with raw SRT bytes.
async fn serve_two_responses() -> (String, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let subs_json = serde_json::to_string(&subs_body("loop1")).expect("subs json");
    let srt = "1\n00:00:01,000 --> 00:00:02,000\nHi\n";
    tokio::spawn(async move {
        for body in [subs_json.as_str(), srt] {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            // Read request headers (until blank line), then respond.
            let mut buf = vec![0u8; 8192];
            let mut received: Vec<u8> = Vec::new();
            loop {
                match socket.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        received.extend_from_slice(&buf[..n]);
                        if received.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (
        format!("http://{addr}/subtitles/movie/tt1.json"),
        format!("http://{addr}/file.srt"),
    )
}

#[tokio::test]
async fn loopback_real_client_loader_and_downloader() {
    let (subs_url, file_url) = serve_two_responses().await;
    let http = ReqwestHttpClient::new();

    let subs = load_addon_subtitles(&[request(&subs_url)], &http).await;
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].id, "loop1");

    let tmp = TempDir::new();
    let dest = tmp.path().join("file.srt");
    let downloader = SubtitleDownloader::with_http(Arc::new(http));
    downloader
        .download_to_file(&file_url, &dest)
        .await
        .expect("loopback download");
    let content = std::fs::read_to_string(&dest).expect("read download");
    assert!(content.contains("Hi"), "{content}");
}
