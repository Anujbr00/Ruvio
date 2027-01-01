//! §6.1 import-through-repositories gate (docs/phase3-design.md):
//! real-shaped Kotlin payloads enter through the Phase 2 importer
//! and are loaded through the new repositories — the test never
//! hand-copies payloads under repo-chosen keys, so it pins
//! importer↔repository key agreement (Q1-A). Runs against all
//! three store impls (Memory, JsonFile, SQLite); repositories are
//! constructed over the import target wrapped as in
//! `ruvio-app::open` (RehydratingStore).
//!
//! Watched assertions landed in step 2; progress assertions
//! (profile isolation + non-active-profile write path) landed in
//! step 3; library assertions grow in step 5.
//!
//! NOT execution-compared — mirrors docs/phase3-design.md §6.1
//! (fixture shape, flow, provider-payload and legacy-untouched
//! assertions).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ruvio_config::{Clock, ManualClock};
use ruvio_library::watch_progress_repository::{
    watch_progress_payload_key, PlaybackProgressInput, WatchProgressRepository,
};
use ruvio_library::watched_repository::{watched_payload_key, WatchedRepository};
use ruvio_storage::{
    import_legacy_dir, InMemorySecureStore, JsonFileStore, KeyValueStore, RehydratingStore,
    SecureStore, SqliteStore,
};

// ---------- temp dir (hand-rolled, mirrors ruvio-storage test helper) ----------

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ruvio-import-repo-test-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("tempdir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

// ---------- store harness: all three impls, restart = reopen ----------

enum StoreKind {
    Memory(Arc<ruvio_storage::MemoryStore>),
    JsonFile(PathBuf),
    Sqlite(PathBuf),
}

impl StoreKind {
    async fn open(&self) -> Arc<dyn KeyValueStore> {
        match self {
            // Memory "restart" is a fresh repository over the same store.
            StoreKind::Memory(store) => store.clone(),
            StoreKind::JsonFile(path) => Arc::new(JsonFileStore::open(path.clone()).await.expect("json store")),
            StoreKind::Sqlite(path) => Arc::new(SqliteStore::open(path.clone()).await.expect("sqlite store")),
        }
    }
}

fn wrapped(
    target: Arc<dyn KeyValueStore>,
    secure: Arc<dyn SecureStore>,
) -> Arc<dyn KeyValueStore> {
    Arc::new(RehydratingStore::new(target, secure))
}

fn repo_for(
    store: Arc<dyn KeyValueStore>,
    profile_id: i64,
) -> WatchedRepository {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(1_705_000_000_000));
    WatchedRepository::new(store, clock, profile_id)
}

fn progress_repo_for(
    store: Arc<dyn KeyValueStore>,
    profile_id: i64,
) -> WatchProgressRepository {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(1_705_000_000_000));
    WatchProgressRepository::new(store, clock, profile_id)
}

// ---------- legacy fixture (SharedPreferences shape: values are JSON strings) ----------

fn watched_payload_1() -> serde_json::Value {
    serde_json::json!({
        "items": [
            {"id": "tt-movie", "type": "movie", "name": "Movie One", "markedAtEpochMs": 1704067200000i64, "futureItemField": true},
            {"id": "tt-show", "type": "series", "name": "Show", "season": 1, "episode": 2, "markedAtEpochMs": 1704153600000i64},
            {"id": "tt-legacy", "type": "movie", "name": "Legacy", "markedAtEpochMs": 20240101120000i64}
        ],
        "fullyWatchedSeriesKeys": ["series:tt-show:-1:-1"],
        "dirtyWatchedKeys": ["movie:tt-movie:-1:-1"],
        "providerPayloads": {
            "trakt": {
                "items": [{"id": "tt-provider", "type": "movie", "name": "Provider Movie", "markedAtEpochMs": 123}],
                "dirtyWatchedKeys": ["movie:tt-provider:-1:-1"],
                "futureProviderField": "keep-me"
            }
        },
        "futureTopField": "keep-me-top"
    })
}

fn watched_payload_2() -> serde_json::Value {
    serde_json::json!({
        "items": [
            {"id": "tt-other", "type": "movie", "name": "Other Profile Movie", "markedAtEpochMs": 99}
        ]
    })
}

fn watch_progress_payload_1() -> serde_json::Value {
    serde_json::json!({
        "entries": [
            {"contentType": "series", "parentMetaId": "tt-show", "parentMetaType": "series", "videoId": "tt-show:1:1", "title": "Show", "seasonNumber": 1, "episodeNumber": 1, "episodeTitle": "Pilot", "lastPositionMs": 1800000, "durationMs": 3600000, "lastUpdatedEpochMs": 1704500000000i64, "isCompleted": false, "futureField": true},
            {"contentType": "movie", "parentMetaId": "tt-movie", "parentMetaType": "movie", "videoId": "tt-movie", "title": "Movie One", "lastPositionMs": 3600000, "durationMs": 3600000, "lastUpdatedEpochMs": 1704600000000i64, "isCompleted": true},
            {"contentType": "series", "parentMetaId": "tt-server", "parentMetaType": "series", "videoId": "tt-server:1:1", "title": "Server Show", "seasonNumber": 1, "episodeNumber": 1, "lastPositionMs": 720000, "durationMs": 3600000, "lastUpdatedEpochMs": 1704400000000i64, "isCompleted": false, "progressKey": "srv-key-123"}
        ],
        "lastSuccessfulPushEpochMs": 1704500000000i64,
        "deltaCursorEventId": 42,
        "deltaInitialized": true,
        "dirtyProgressKeys": ["tt-show_s1e1", "srv-key-123", "ghost-key"],
        "futureProgressField": "keep-me-progress"
    })
}

fn watch_progress_payload_2() -> serde_json::Value {
    serde_json::json!({
        "entries": [
            {"contentType": "movie", "parentMetaId": "tt-other-movie", "parentMetaType": "movie", "videoId": "tt-other-movie", "title": "Other Profile Movie", "lastPositionMs": 600000, "durationMs": 3600000, "lastUpdatedEpochMs": 1704700000000i64, "isCompleted": false}
        ],
        "dirtyProgressKeys": ["tt-other-movie"]
    })
}

fn write_legacy_fixture(dir: &Path) {
    std::fs::create_dir_all(dir).expect("legacy dir");
    let doc = serde_json::json!({
        "watched_payload_1": watched_payload_1().to_string(),
        "watched_payload_2": watched_payload_2().to_string(),
    });
    std::fs::write(
        dir.join("nuvio_watched.json"),
        serde_json::to_string_pretty(&doc).expect("fixture json"),
    )
    .expect("write fixture");
    let progress_doc = serde_json::json!({
        "watch_progress_payload_1": watch_progress_payload_1().to_string(),
        "watch_progress_payload_2": watch_progress_payload_2().to_string(),
    });
    std::fs::write(
        dir.join("nuvio_watch_progress.json"),
        serde_json::to_string_pretty(&progress_doc).expect("progress fixture json"),
    )
    .expect("write progress fixture");
}

fn snapshot_dir(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name().to_string_lossy().to_string();
        let text = std::fs::read_to_string(entry.path()).expect("read fixture");
        out.insert(name, text);
    }
    out
}

// ---------- scenario ----------

async fn run_scenario(kind: StoreKind) {
    let tmp = TempDir::new();
    let legacy_dir = tmp.file("legacy");
    write_legacy_fixture(&legacy_dir);
    let legacy_before = snapshot_dir(&legacy_dir);

    let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
    let target = kind.open().await;
    let report = import_legacy_dir(&legacy_dir, target.as_ref(), secure.as_ref())
        .await
        .expect("import");
    assert!(report.complete, "only mapped stores in fixture: {report:?}");

    let store = wrapped(target.clone(), secure.clone());

    // Profile 1 sees its imported payload through the repository.
    let repo1 = repo_for(store.clone(), 1);
    repo1.ensure_loaded().await.expect("load p1");
    let token1 = repo1.token();
    assert!(repo1.is_watched("tt-movie", "movie", None, None), "movie watched");
    assert!(repo1.is_watched("tt-movie", "film", None, None), "alias lookup");
    assert!(repo1.is_watched("tt-show", "series", Some(1), Some(2)), "episode watched");
    assert!(repo1.is_watched("tt-show", "tv", Some(1), Some(2)), "episode via alias type");
    assert!(repo1.is_fully_watched_series("tt-show", "series"), "fully-watched key");
    assert!(!repo1.is_watched("tt-other", "movie", None, None), "profile isolation");
    assert!(!repo1.is_watched("tt-provider", "movie", None, None), "provider items isolated (Q3)");
    assert!(repo1.dirty_keys().contains("movie:tt-movie:-1:-1"), "dirty keys intact");
    let snap = repo1.snapshot();
    let legacy_row = snap
        .items
        .iter()
        .find(|i| i.id == "tt-legacy")
        .expect("legacy row");
    assert_eq!(legacy_row.marked_at_epoch_ms, 1_704_110_400_000, "compact ts normalized");

    // Profile 2 sees only its own item; profile 3 is absent/empty.
    let repo2 = repo_for(store.clone(), 2);
    repo2.ensure_loaded().await.expect("load p2");
    assert!(repo2.is_watched("tt-other", "movie", None, None));
    assert!(!repo2.is_watched("tt-movie", "movie", None, None));
    let repo3 = repo_for(store.clone(), 3);
    repo3.ensure_loaded().await.expect("load p3");
    assert!(repo3.snapshot().items.is_empty());
    assert!(repo3.is_loaded());

    // Profile 1 progress loads through the repository (step 3).
    let prog1 = progress_repo_for(store.clone(), 1);
    prog1.ensure_loaded().await.expect("load progress p1");
    let ep_row = prog1
        .progress_for_video("tt-show:1:1", None, None, None)
        .await
        .expect("lookup")
        .expect("episode progress");
    assert_eq!(ep_row.last_position_ms, 1_800_000);
    assert!(!ep_row.is_completed);
    let movie_row = prog1
        .progress_for_video("tt-movie", None, None, None)
        .await
        .expect("lookup")
        .expect("completed movie progress");
    assert!(movie_row.is_completed);
    assert!(prog1
        .progress_for_video("tt-server:1:1", None, None, None)
        .await
        .expect("lookup")
        .is_some(), "opaque server progressKey entry loads");
    assert_eq!(
        prog1.dirty_keys(),
        ["tt-show_s1e1".to_string(), "srv-key-123".to_string()].into_iter().collect(),
        "dirty keys intact, ghost key intersected out by codec decode"
    );
    let resume = prog1
        .resume_entry_for_series("tt-show")
        .await
        .expect("resume lookup")
        .expect("resume entry");
    assert_eq!(resume.video_id, "tt-show:1:1");
    let cw = prog1.continue_watching().await.expect("continue watching");
    assert!(cw.iter().any(|e| e.video_id == "tt-show:1:1"), "in-progress episode in CW: {cw:?}");
    assert!(!cw.iter().any(|e| e.video_id == "tt-movie"), "completed seed not a CW resume row");

    // Progress profile isolation + absent profile 3.
    let prog2 = progress_repo_for(store.clone(), 2);
    prog2.ensure_loaded().await.expect("load progress p2");
    assert!(prog2
        .progress_for_video("tt-show:1:1", None, None, None)
        .await
        .expect("lookup")
        .is_none(), "profile isolation");
    assert!(prog2
        .progress_for_video("tt-other-movie", None, None, None)
        .await
        .expect("lookup")
        .is_some());
    let prog3 = progress_repo_for(store.clone(), 3);
    prog3.ensure_loaded().await.expect("load progress p3");
    assert!(prog3.snapshot().entries.is_empty() && prog3.is_loaded());

    // Mutate through the repository: mark a new movie, unmark the episode.
    let new_item = ruvio_models::WatchedItem {
        id: "tt-new".to_string(),
        media_type: "movie".to_string(),
        name: "New Movie".to_string(),
        ..Default::default()
    };
    repo1.mark_watched(&token1, std::slice::from_ref(&new_item)).await.expect("mark new");
    repo1
        .unmark_watched_by_id(&token1, "tt-show", "series", Some(1), Some(2))
        .await
        .expect("unmark episode");

    // Progress mutations: upsert a new movie, clear the server-key
    // row, and flush playback into profile 2 (non-active path)
    // through profile 1's repository instance.
    let prog_token = prog1.token();
    let _ = prog_token; // upserts route by target profile, no token
    prog1
        .upsert_playback_progress(
            &PlaybackProgressInput {
                target_profile_id: 1,
                content_type: "movie".to_string(),
                parent_meta_id: "tt-new-movie".to_string(),
                parent_meta_type: "movie".to_string(),
                video_id: "tt-new-movie".to_string(),
                title: "New Movie".to_string(),
                position_ms: 1_800_000,
                duration_ms: 3_600_000,
                ..Default::default()
            },
            true,
            false,
        )
        .await
        .expect("upsert progress");
    prog1
        .clear_progress(&["tt-server:1:1".to_string()], Some("tt-server"))
        .await
        .expect("clear server progress");
    prog1
        .upsert_playback_progress(
            &PlaybackProgressInput {
                target_profile_id: 2,
                content_type: "movie".to_string(),
                parent_meta_id: "tt-flush".to_string(),
                parent_meta_type: "movie".to_string(),
                video_id: "tt-flush".to_string(),
                title: "Flushed Movie".to_string(),
                position_ms: 500_000,
                duration_ms: 3_600_000,
                ..Default::default()
            },
            true,
            false,
        )
        .await
        .expect("non-active profile flush");

    // Restart: drop handles, reopen the store, reload.
    drop(repo1);
    drop(target);
    let target2 = kind.open().await;
    let store2 = wrapped(target2.clone(), secure.clone());
    let repo1b = repo_for(store2.clone(), 1);
    repo1b.ensure_loaded().await.expect("reload p1");
    assert!(repo1b.is_watched("tt-new", "movie", None, None), "mark survived restart");
    assert!(!repo1b.is_watched("tt-show", "series", Some(1), Some(2)), "unmark survived restart");
    assert!(repo1b.is_watched("tt-movie", "movie", None, None), "imported row intact");

    // Progress edits survive the restart; the non-active flush
    // landed in profile 2's payload only.
    let prog1b = progress_repo_for(store2.clone(), 1);
    prog1b.ensure_loaded().await.expect("reload progress p1");
    assert!(prog1b.progress_for_video("tt-new-movie", None, None, None).await.expect("lookup").is_some(), "upsert survived restart");
    assert!(prog1b.progress_for_video("tt-server:1:1", None, None, None).await.expect("lookup").is_none(), "clear survived restart");
    assert!(prog1b.dirty_keys().contains("tt-show_s1e1"), "imported dirty key intact");
    assert!(!prog1b.dirty_keys().contains("srv-key-123"), "cleared row's dirty key purged");
    let prog2b = progress_repo_for(store2.clone(), 2);
    prog2b.ensure_loaded().await.expect("reload progress p2");
    assert!(prog2b.progress_for_video("tt-flush", None, None, None).await.expect("lookup").is_some(), "non-active flush persisted");
    assert!(prog2b.progress_for_video("tt-new-movie", None, None, None).await.expect("lookup").is_none(), "flush did not leak into profile 1 write set");

    // Re-run the importer: repository edits win (manifest dirty protection).
    let report2 = import_legacy_dir(&legacy_dir, target2.as_ref(), secure.as_ref())
        .await
        .expect("re-import");
    assert!(report2.complete);
    let repo1c = repo_for(store2.clone(), 1);
    repo1c.ensure_loaded().await.expect("load after re-import");
    assert!(repo1c.is_watched("tt-new", "movie", None, None), "edit wins over re-import");
    assert!(!repo1c.is_watched("tt-show", "series", Some(1), Some(2)), "delete stays deleted");
    let prog1c = progress_repo_for(store2.clone(), 1);
    prog1c.ensure_loaded().await.expect("progress after re-import");
    assert!(prog1c.progress_for_video("tt-new-movie", None, None, None).await.expect("lookup").is_some(), "progress edit wins over re-import");
    assert!(prog1c.progress_for_video("tt-server:1:1", None, None, None).await.expect("lookup").is_none(), "progress clear wins over re-import");

    // Provider payload + unknown fields survive decode→persist→reload
    // at field level (read back raw — the one deliberate non-API read).
    let raw = store2
        .get(&watched_payload_key(1))
        .await
        .expect("read raw")
        .expect("payload present");
    let value: serde_json::Value = serde_json::from_str(&raw).expect("parse raw");
    let fixture_provider = watched_payload_1()["providerPayloads"]["trakt"].clone();
    assert_eq!(value["providerPayloads"]["trakt"], fixture_provider, "provider payload untouched");
    assert_eq!(value["futureTopField"], serde_json::json!("keep-me-top"), "unknown top field");
    let movie_item = value["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["id"] == "tt-movie")
        .expect("movie item");
    assert_eq!(movie_item["futureItemField"], serde_json::json!(true), "unknown item field");

    // Progress payload: unknown top-level/entry fields and delta
    // bookkeeping survive decode→persist→reload.
    let progress_raw = store2
        .get(&watch_progress_payload_key(1))
        .await
        .expect("read progress raw")
        .expect("progress payload present");
    let progress_value: serde_json::Value =
        serde_json::from_str(&progress_raw).expect("parse progress raw");
    assert_eq!(progress_value["futureProgressField"], serde_json::json!("keep-me-progress"));
    assert_eq!(progress_value["deltaCursorEventId"], serde_json::json!(42), "delta cursor preserved");
    assert_eq!(progress_value["deltaInitialized"], serde_json::json!(true));
    assert_eq!(progress_value["lastSuccessfulPushEpochMs"], serde_json::json!(1_704_500_000_000i64));
    let ep_item = progress_value["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| e["videoId"] == "tt-show:1:1")
        .expect("episode entry");
    assert_eq!(ep_item["futureField"], serde_json::json!(true), "unknown entry field");

    // Legacy sources byte-identical throughout.
    assert_eq!(snapshot_dir(&legacy_dir), legacy_before, "legacy files untouched");
}

#[tokio::test]
async fn import_through_watched_repository_memory() {
    run_scenario(StoreKind::Memory(Arc::new(ruvio_storage::MemoryStore::new()))).await;
}

#[tokio::test]
async fn import_through_watched_repository_json_file() {
    let tmp = TempDir::new();
    let path = tmp.file("ruvio-kv.json");
    run_scenario(StoreKind::JsonFile(path)).await;
}

#[tokio::test]
async fn import_through_watched_repository_sqlite() {
    let tmp = TempDir::new();
    let path = tmp.file("ruvio-kv.sqlite");
    run_scenario(StoreKind::Sqlite(path)).await;
}
