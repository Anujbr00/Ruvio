//! AniList/MyAnimeList loopback tests: bind-on-first-sight,
//! auto-add, progress/complete rules, no-regress/no-op, snapshot
//! mapping. Servers are raw loopback HTTP responders (same style
//! as the sync wire tests); no real network.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruvio_tracking::{
    anime_content_key, decide_anime_update, pick_anime_candidate, score_anime_candidate,
    target_anime_progress, AnilistClient, AnimeListStatus, AnimeMediaRef, MyAnimeListClient,
    OAuthTokenSet, RemoteListEntry, TrackTarget, TrackerBindings, TrackingProviderApi,
};
use ruvio_tracking::myanimelist::MAL_TOKEN_URL;
use ruvio_models::{TrackingExternalIds, TrackingListStatus, TrackingScrobbleAction};
use ruvio_storage::{KeyValueStore, MemoryStore};

fn bundle() -> Arc<dyn KeyValueStore> {
    Arc::new(MemoryStore::new())
}

async fn bindings(store: Arc<dyn KeyValueStore>) -> TrackerBindings {
    TrackerBindings::new(store, 1)
}

fn target(title: &str, season: Option<i64>, episode: Option<i64>) -> TrackTarget {
    TrackTarget {
        media_type: "series".to_string(),
        title: title.to_string(),
        year: Some(2023),
        external_ids: TrackingExternalIds::default(),
        season,
        episode,
        watched_at_epoch_ms: Some(1_700_000_000_000),
    }
}

// ---------------- shared rule units ----------------

#[test]
fn content_keys_per_season_and_movie() {
    assert_eq!(anime_content_key("tmdb:1", Some(2), true), "tmdb:1:s2");
    assert_eq!(anime_content_key("tmdb:1", None, true), "tmdb:1:s1");
    assert_eq!(anime_content_key("tmdb:1", None, false), "tmdb:1");
}

#[test]
fn decide_rules() {
    let remote = RemoteListEntry {
        provider_media_id: 1,
        list_id: Some(9),
        status: AnimeListStatus::Watching,
        progress: 5,
        total: Some(12),
        score: 0,
        title: "X".into(),
    };
    // advance
    assert_eq!(
        decide_anime_update(Some(&remote), 8, Some(12)),
        Some((AnimeListStatus::Watching, 8))
    );
    // no-op at same progress
    assert_eq!(decide_anime_update(Some(&remote), 5, Some(12)), None);
    // no regress
    assert_eq!(decide_anime_update(Some(&remote), 3, Some(12)), None);
    // complete at total
    assert_eq!(
        decide_anime_update(Some(&remote), 12, Some(12)),
        Some((AnimeListStatus::Completed, 12))
    );
    // unknown total never completes
    assert_eq!(
        decide_anime_update(Some(&remote), 99, None),
        Some((AnimeListStatus::Watching, 99))
    );
    // completed remote never reopens
    let done = RemoteListEntry { status: AnimeListStatus::Completed, progress: 12, ..remote.clone() };
    assert_eq!(decide_anime_update(Some(&done), 3, Some(12)), None);
    // unlisted starts at target progress
    assert_eq!(
        decide_anime_update(None, 1, Some(12)),
        Some((AnimeListStatus::Watching, 1))
    );
    // repeating sticks
    let rep = RemoteListEntry { status: AnimeListStatus::Repeating, progress: 2, ..remote.clone() };
    assert_eq!(
        decide_anime_update(Some(&rep), 4, Some(12)),
        Some((AnimeListStatus::Repeating, 4))
    );
}

#[test]
fn target_progress_mapping() {
    assert_eq!(target_anime_progress(&target("A", Some(1), Some(7)), true), 7);
    assert_eq!(target_anime_progress(&target("A", Some(1), Some(7)), false), 6);
    let movie = TrackTarget { media_type: "movie".into(), episode: None, season: None, ..target("M", None, None) };
    assert_eq!(target_anime_progress(&movie, true), 1);
    assert_eq!(target_anime_progress(&movie, false), 0);
}

#[test]
fn candidate_scoring_prefers_exact_current_season_format() {
    let tv = AnimeMediaRef {
        provider_media_id: 10,
        titles: vec!["Frieren".into(), "Sousou no Frieren".into()],
        format: Some("TV".into()),
        year: Some(2023),
        episodes: Some(28),
        popularity: 300_000,
    };
    let movie = AnimeMediaRef {
        provider_media_id: 11,
        titles: vec!["Frieren".into()],
        format: Some("MOVIE".into()),
        year: Some(2023),
        episodes: Some(1),
        popularity: 100_000,
    };
    let candidates = vec![movie.clone(), tv.clone()];
    let picked = pick_anime_candidate(&candidates, "Frieren", Some(2023), false)
        .expect("confident tv pick");
    assert_eq!(picked.provider_media_id, 10);
    assert!(score_anime_candidate("Frieren", Some(2023), false, &tv)
        > score_anime_candidate("Frieren", Some(2023), false, &movie));
    // unrelated title -> no confident pick
    assert!(pick_anime_candidate(&[tv], "One Piece", Some(1999), false).is_none());
}

// ---------------- loopback server ----------------

struct Recorded {
    requests: Vec<String>,
    saves: Vec<serde_json::Value>,
    puts: Vec<String>,
    deletes: usize,
    find_progress: Option<i64>,
    find_status: String,
}

fn spawn_server(handler: Arc<dyn Fn(&str, &str) -> (u16, String) + Send + Sync>, recorded: Arc<Mutex<Recorded>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || loop {
        let Ok((mut stream, _)) = listener.accept() else { break };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        // read headers
        let header_end = loop {
            match stream.read(&mut chunk) {
                Ok(0) => break None,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = find(&buf, b"\r\n\r\n") {
                        break Some(pos + 4);
                    }
                }
                Err(_) => break None,
            }
        };
        let Some(header_end) = header_end else { continue };
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_length: usize = head
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
            .and_then(|l| l.split(':').nth(1))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        while buf.len() < header_end + content_length {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
        let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
        {
            let mut rec = recorded.lock().expect("recorded");
            rec.requests.push(format!("{path} {body}"));
            if body.contains("SaveMediaListEntry") || path.contains("/animelist") && head.starts_with("PUT") {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                    rec.saves.push(v);
                } else {
                    rec.puts.push(body.clone());
                }
            }
            if head.starts_with("DELETE") {
                rec.deletes += 1;
            }
        }
        let (status, payload) = handler(&path, &body);
        let reason = if status == 200 { "OK" } else { "ERR" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
            payload.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    });
    format!("http://{addr}")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------------- AniList ----------------

#[tokio::test]
async fn anilist_bind_add_progress_complete() {
    let recorded = Arc::new(Mutex::new(Recorded {
        requests: Vec::new(),
        saves: Vec::new(),
        puts: Vec::new(),
        deletes: 0,
        find_progress: None,
        find_status: "CURRENT".into(),
    }));
    let handler = {
        let recorded = recorded.clone();
        move |_path: &str, body: &str| -> (u16, String) {
            if body.contains("Viewer") {
                (200, r#"{"data":{"Viewer":{"id":42,"name":"tester"}}}"#.into())
            } else if body.contains("SEARCH_MATCH") {
                (200, r#"{"data":{"Page":{"media":[{"id":99,"title":{"romaji":"Sousou no Frieren","english":"Frieren","native":"x","userPreferred":"Frieren"},"format":"TV","episodes":12,"seasonYear":2023,"popularity":500000}]}}}"#.into())
            } else if body.contains("SaveMediaListEntry") {
                let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
                let vars = v["variables"].clone();
                {
                    let mut rec = recorded.lock().expect("rec");
                    rec.find_progress = vars["progress"].as_i64();
                    rec.find_status = vars["status"].as_str().unwrap_or("").to_string();
                    rec.saves.push(vars.clone());
                }
                (200, serde_json::json!({"data":{"SaveMediaListEntry":{"id":7,"status":vars["status"],"progress":vars["progress"],"media":{"id":99,"episodes":12}}}}).to_string())
            } else if body.contains("mediaList") {
                let (prog, status) = {
                    let rec = recorded.lock().expect("rec");
                    (rec.find_progress, rec.find_status.clone())
                };
                match prog {
                    Some(p) => (200, serde_json::json!({"data":{"Page":{"mediaList":[{"id":7,"status":status,"progress":p,"media":{"id":99,"episodes":12}}]}}}).to_string()),
                    None => (200, r#"{"data":{"Page":{"mediaList":[]}}}"#.into()),
                }
            } else if body.contains("Media(") {
                (200, r#"{"data":{"Media":{"id":99,"title":{"userPreferred":"Frieren"},"format":"TV","episodes":12,"seasonYear":2023,"popularity":1}}}"#.into())
            } else if body.contains("MediaListCollection") {
                (200, r#"{"data":{"MediaListCollection":{"lists":[{"entries":[{"id":7,"status":"CURRENT","progress":5,"media":{"id":99,"episodes":12,"title":{"userPreferred":"Frieren"},"format":"TV"}}]}]}}}"#.into())
            } else {
                (200, "{}".into())
            }
        }
    };
    let base = spawn_server(Arc::new(handler), recorded.clone());
    let config = ruvio_tracking::anilist::AnilistConfig::new("test-client").with_base_url(base);
    let mut client = AnilistClient::with_token(config, "tok");
    let viewer = client.login_with_token("tok").await.expect("login");
    assert_eq!(viewer.id, 42);

    let store = bundle();
    let b = bindings(store.clone()).await;
    let key = "series:frieren:s1";

    // episode 5 completed -> auto-add CURRENT/5
    let saved = client.sync_target(&b, key, &target("Frieren", Some(1), Some(5)), true).await.expect("sync 5");
    assert_eq!(saved.status, AnimeListStatus::Watching);
    assert_eq!(saved.progress, 5);
    let binding = b.get(&key).await.expect("get").expect("binding saved");
    assert_eq!(binding.anilist_media_id, Some(99));
    assert_eq!(binding.anilist_list_id, Some(7));

    // same episode again -> no-op (no extra save)
    let before = recorded.lock().expect("rec").saves.len();
    client.sync_target(&b, key, &target("Frieren", Some(1), Some(5)), true).await.expect("sync noop");
    assert_eq!(recorded.lock().expect("rec").saves.len(), before);

    // episode 12 -> COMPLETED
    let done = client.sync_target(&b, key, &target("Frieren", Some(1), Some(12)), true).await.expect("sync 12");
    assert_eq!(done.status, AnimeListStatus::Completed);

    // snapshot maps entry
    let snap = client.fetch_snapshot().await.expect("snapshot");
    assert_eq!(snap.library.len(), 1);
    assert_eq!(snap.library[0].name, "Frieren");
    assert_eq!(snap.library[0].status, Some(TrackingListStatus::Watching));
    assert_eq!(snap.watched.first().and_then(|w| w.episode), Some(5));
}

#[tokio::test]
async fn anilist_trait_scrobble_binds_and_no_confident_match_errors() {
    let recorded = Arc::new(Mutex::new(Recorded {
        requests: Vec::new(), saves: Vec::new(), puts: Vec::new(), deletes: 0,
        find_progress: None, find_status: "CURRENT".into(),
    }));
    let handler = move |_p: &str, body: &str| -> (u16, String) {
        if body.contains("Viewer") {
            (200, r#"{"data":{"Viewer":{"id":1,"name":"t"}}}"#.into())
        } else if body.contains("SEARCH_MATCH") {
            (200, r#"{"data":{"Page":{"media":[{"id":5,"title":{"userPreferred":"Totally Different Show"},"format":"TV","episodes":24,"seasonYear":2020,"popularity":10}]}}}"#.into())
        } else if body.contains("SaveMediaListEntry") {
            (200, r#"{"data":{"SaveMediaListEntry":{"id":3,"status":"CURRENT","progress":1,"media":{"id":5,"episodes":24}}}}"#.into())
        } else if body.contains("mediaList") {
            (200, r#"{"data":{"Page":{"mediaList":[]}}}"#.into())
        } else {
            (200, "{}".into())
        }
    };
    let base = spawn_server(Arc::new(handler), recorded.clone());
    let store = bundle();
    let config = ruvio_tracking::anilist::AnilistConfig::new("c").with_base_url(base);
    let client = AnilistClient::with_token(config, "tok").with_bindings(bindings(store).await);

    // no confident match -> error, nothing added
    let err = client.scrobble(TrackingScrobbleAction::Stop, &target("Frieren", Some(1), Some(1)), 100.0).await;
    assert!(err.is_err(), "expected no-confident-match error");
    assert_eq!(recorded.lock().expect("rec").saves.len(), 0);
}

// ---------------- MyAnimeList ----------------

#[tokio::test]
async fn mal_token_flow_and_sync() {
    let recorded = Arc::new(Mutex::new(Recorded {
        requests: Vec::new(), saves: Vec::new(), puts: Vec::new(), deletes: 0,
        find_progress: None, find_status: "watching".into(),
    }));
    let handler = {
        let recorded = recorded.clone();
        move |path: &str, body: &str| -> (u16, String) {
            if path.contains("/oauth2/token") {
                if body.contains("authorization_code") {
                    assert!(body.contains("code_verifier=verifier-123"), "pkce verifier sent: {body}");
                }
                (200, r#"{"access_token":"at","refresh_token":"rt","expires_in":3600,"token_type":"Bearer"}"#.into())
            } else if path.contains("/users/@me/animelist") {
                (200, r#"{"data":[{"node":{"id":21,"title":"Frieren","media_type":"tv","num_episodes":12},"list_status":{"status":"watching","score":0,"num_episodes_watched":4,"is_rewatching":false}}]}"#.into())
            } else if path.contains("/users/@me") {
                (200, r#"{"id":9,"name":"tester"}"#.into())
            } else if path.contains("/anime?q=") {
                (200, r#"{"data":[{"node":{"id":21,"title":"Sousou no Frieren","alternative_titles":{"en":"Frieren"},"media_type":"tv","num_episodes":12,"start_date":"2023-09-29"}}]}"#.into())
            } else if path.contains("/animelist") && body.is_empty() {
                // DELETE (no body) arrives here too; handler can't
                // see the method, recorded.deletes tracks it.
                (200, "{}".into())
            } else if path.contains("/anime/21") {
                let (prog, status) = {
                    let rec = recorded.lock().expect("rec");
                    (rec.find_progress, rec.find_status.clone())
                };
                match prog {
                    Some(p) => (200, serde_json::json!({"id":21,"title":"Frieren","media_type":"tv","num_episodes":12,"my_list_status":{"status":status,"score":0,"num_episodes_watched":p,"is_rewatching":false}}).to_string()),
                    None => (200, r#"{"id":21,"title":"Frieren","media_type":"tv","num_episodes":12}"#.into()),
                }
            } else {
                (200, "{}".into())
            }
        }
    };
    let base = spawn_server(Arc::new(handler), recorded.clone());
    let config = ruvio_tracking::myanimelist::MalConfig::new("cid", "ruvio://oauth")
        .with_base_url(format!("{base}/v2"))
        .with_token_url(format!("{base}/v1/oauth2/token"));
    let mut client = MyAnimeListClient::new(config);
    assert_eq!(MAL_TOKEN_URL, "https://myanimelist.net/v1/oauth2/token");

    let token = client.login_with_code("code-1", "verifier-123").await.expect("login");
    assert_eq!(token.access_token, "at");

    let store = bundle();
    let b = bindings(store.clone()).await;
    let t4 = target("Frieren", Some(1), Some(4));
    let key = ruvio_tracking::myanimelist::content_key_for(&t4);

    let saved = client.sync_target(&b, &key, &t4, true).await.expect("put 4");
    assert_eq!(saved.progress, 4);
    assert_eq!(saved.status, AnimeListStatus::Watching);
    let puts = recorded.lock().expect("rec").puts.clone();
    assert!(puts.iter().any(|p| p.contains("num_episodes_watched=4") && p.contains("status=watching")), "puts: {puts:?}");
    assert_eq!(b.get(&key).await.expect("get").expect("binding").mal_id, Some(21));

    // refresh path
    let refreshed = client.refresh().await.expect("refresh");
    assert!(!refreshed.access_token.is_empty());

    // delete via trait surface
    let client2 = MyAnimeListClient::with_token(
        ruvio_tracking::myanimelist::MalConfig::new("cid", "ruvio://oauth")
            .with_base_url(format!("{base}/v2"))
            .with_token_url(format!("{base}/v1/oauth2/token")),
        OAuthTokenSet { access_token: "at".into(), refresh_token: "rt".into(), expires_in: 3600, scope: None, created_at: 0 },
    ).with_bindings(bindings(store.clone()).await);
    client2.remove_history(&[target("Frieren", Some(1), Some(4))]).await.expect("remove");
    assert!(recorded.lock().expect("rec").deletes >= 1);
}

#[tokio::test]
async fn mal_snapshot_maps_list() {
    let recorded = Arc::new(Mutex::new(Recorded {
        requests: Vec::new(), saves: Vec::new(), puts: Vec::new(), deletes: 0,
        find_progress: None, find_status: "watching".into(),
    }));
    let handler = move |path: &str, _body: &str| -> (u16, String) {
        if path.contains("/users/@me/animelist") {
            (200, r#"{"data":[{"node":{"id":21,"title":"Frieren","media_type":"tv","num_episodes":12},"list_status":{"status":"completed","score":8,"num_episodes_watched":12,"is_rewatching":false}}]}"#.into())
        } else {
            (200, "{}".into())
        }
    };
    let base = spawn_server(Arc::new(handler), recorded.clone());
    let config = ruvio_tracking::myanimelist::MalConfig::new("cid", "ruvio://oauth").with_base_url(format!("{base}/v2"));
    let client = MyAnimeListClient::with_token(
        config,
        OAuthTokenSet { access_token: "at".into(), refresh_token: "rt".into(), expires_in: 3600, scope: None, created_at: 0 },
    );
    let snap = client.fetch_snapshot().await.expect("snapshot");
    assert_eq!(snap.library.len(), 1);
    assert_eq!(snap.library[0].status, Some(TrackingListStatus::Completed));
    assert_eq!(snap.watched.first().and_then(|w| w.episode), Some(12));
}
