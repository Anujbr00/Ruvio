//! §6.1 import-through-repositories gate (docs/phase3-design.md):
//! real-shaped Kotlin payloads enter through the Phase 2 importer
//! and are loaded through the new repositories — the test never
//! hand-copies payloads under repo-chosen keys, so it pins
//! importer↔repository key agreement (Q1-A). Runs against all
//! three store impls (Memory, JsonFile, SQLite); repositories are
//! constructed over the import target wrapped as in
//! `ruvio-app::open` (RehydratingStore).
//!
//! Watched assertions landed in step 2; progress (step 3) and
//! library (step 5) assertions grow into this same flow.
//!
//! NOT execution-compared — mirrors docs/phase3-design.md §6.1
//! (fixture shape, flow, provider-payload and legacy-untouched
//! assertions).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ruvio_config::{Clock, ManualClock};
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

    // Re-run the importer: repository edits win (manifest dirty protection).
    let report2 = import_legacy_dir(&legacy_dir, target2.as_ref(), secure.as_ref())
        .await
        .expect("re-import");
    assert!(report2.complete);
    let repo1c = repo_for(store2.clone(), 1);
    repo1c.ensure_loaded().await.expect("load after re-import");
    assert!(repo1c.is_watched("tt-new", "movie", None, None), "edit wins over re-import");
    assert!(!repo1c.is_watched("tt-show", "series", Some(1), Some(2)), "delete stays deleted");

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
