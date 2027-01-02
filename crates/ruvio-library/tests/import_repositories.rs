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
//! step 3; CW-preferences + resume-prompt assertions (incl. the
//! already-migrated-install rerun scenario) landed in step 4;
//! library assertions (profile isolation, pending-key load
//! filtering, unknown-field survival) landed in step 5.
//!
//! NOT execution-compared — mirrors docs/phase3-design.md §6.1
//! (fixture shape, flow, provider-payload and legacy-untouched
//! assertions).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ruvio_config::{Clock, ManualClock};
use ruvio_library::continue_watching_preferences::{
    continue_watching_preferences_payload_key, ContinueWatchingPreferencesRepository,
};
use ruvio_library::library_repository::{library_payload_key, LibraryRepository};
use ruvio_library::resume_prompt::ResumePromptRepository;
use ruvio_library::watch_progress_repository::{
    watch_progress_payload_key, PlaybackProgressInput, WatchProgressRepository,
};
use ruvio_library::watched_repository::{watched_payload_key, WatchedRepository};
use ruvio_models::{
    ContinueWatchingClickAction, ContinueWatchingSectionStyle, ContinueWatchingSortMode,
    TrackingListStatus,
};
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

fn cw_repo_for(
    store: Arc<dyn KeyValueStore>,
    profile_id: i64,
) -> ContinueWatchingPreferencesRepository {
    ContinueWatchingPreferencesRepository::new(store, profile_id)
}

fn resume_repo_for(store: Arc<dyn KeyValueStore>, profile_id: i64) -> ResumePromptRepository {
    ResumePromptRepository::new(store, profile_id)
}

fn library_repo_for(store: Arc<dyn KeyValueStore>, profile_id: i64) -> LibraryRepository {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch_ms(1_705_000_000_000));
    LibraryRepository::new(store, clock, profile_id)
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

fn cw_preferences_payload_1() -> serde_json::Value {
    serde_json::json!({
        "isVisible": false,
        "style": "Wide",
        "upNextFromFurthestEpisode": false,
        "use_episode_thumbnails_in_cw": false,
        "show_unaired_next_up": false,
        "show_premieres_in_cw": false,
        "blur_continue_watching_next_up": true,
        "dismissedNextUpKeys": [" tt-show ", "tt-show|1|2", "", "tt-other"],
        "showResumePromptOnLaunch": false,
        "sort_mode": "STREAMING_STYLE",
        "click_action": "DETAILS",
        "futureCwField": "dropped-on-rewrite"
    })
}

fn cw_preferences_payload_2() -> serde_json::Value {
    serde_json::json!({
        "style": "Poster",
        "dismissedNextUpKeys": ["tt-p2"]
    })
}

/// Step-4 stores (main §6.1 scenario): CW preferences payloads are
/// JSON strings; resume-prompt values keep their SharedPreferences
/// JSON types (bool stays bool in the fixture document).
fn write_step4_fixture(dir: &Path) {
    let cw_doc = serde_json::json!({
        "continue_watching_preferences_payload_1": cw_preferences_payload_1().to_string(),
        "continue_watching_preferences_payload_2": cw_preferences_payload_2().to_string(),
    });
    std::fs::write(
        dir.join("nuvio_continue_watching_preferences.json"),
        serde_json::to_string_pretty(&cw_doc).expect("cw fixture json"),
    )
    .expect("write cw fixture");
    let resume_doc = serde_json::json!({
        "was_in_player_1": true,
        "last_player_video_id_1": "tt-show:1:1",
        "was_in_player_2": false,
        "last_player_video_id_2": "tt-other-movie",
    });
    std::fs::write(
        dir.join("nuvio_resume_prompt.json"),
        serde_json::to_string_pretty(&resume_doc).expect("resume fixture json"),
    )
    .expect("write resume fixture");
}

/// Legacy values used by the already-migrated-install rerun test:
/// deliberately different from the Ruvio edits made before the
/// rerun, so "kept Ruvio value" assertions are meaningful.
fn write_rerun_step4_files(dir: &Path) {
    let cw_doc = serde_json::json!({
        "continue_watching_preferences_payload_1": r#"{"style":"Wide","dismissedNextUpKeys":["tt-legacy"]}"#,
        "continue_watching_preferences_payload_2": r#"{"style":"Wide","dismissedNextUpKeys":["tt-p2-legacy"]}"#,
    });
    std::fs::write(
        dir.join("nuvio_continue_watching_preferences.json"),
        serde_json::to_string_pretty(&cw_doc).expect("cw rerun fixture json"),
    )
    .expect("write cw rerun fixture");
    let resume_doc = serde_json::json!({
        "was_in_player_1": false,
        "last_player_video_id_1": "tt-legacy:1:1",
        "was_in_player_2": true,
        "last_player_video_id_2": "tt-p2-video",
    });
    std::fs::write(
        dir.join("nuvio_resume_prompt.json"),
        serde_json::to_string_pretty(&resume_doc).expect("resume rerun fixture json"),
    )
    .expect("write resume rerun fixture");
}

fn library_payload_1() -> serde_json::Value {
    serde_json::json!({
        "items": [
            {"id": "tt-show", "type": "series", "name": "Show", "savedAtEpochMs": 1704600000000i64, "status": "watching", "statusUpdatedAt": 1704500000000i64, "futureItemField": true},
            {"id": "tt-movie", "type": "movie", "name": "Movie One", "savedAtEpochMs": 1704700000000i64, "status": "completed", "statusUpdatedAt": 1704700000000i64},
            {"id": "tt-gone", "type": "movie", "name": "Pending Delete", "savedAtEpochMs": 1704400000000i64, "status": "plantowatch", "statusUpdatedAt": 1704400000000i64}
        ],
        "deltaCursorEventId": 7,
        "deltaInitialized": true,
        "pendingUpsertKeys": [
            {"content_id": "tt-show", "content_type": "series"},
            {"content_id": "tt-ghost", "content_type": "movie"}
        ],
        "pendingDeleteKeys": [
            {"content_id": "tt-gone", "content_type": "movie"}
        ],
        "snapshotVersion": 1,
        "futureTopField": "keep-me-library"
    })
}

fn library_payload_2() -> serde_json::Value {
    serde_json::json!({
        "items": [
            {"id": "tt-p2-item", "type": "movie", "name": "Profile Two", "savedAtEpochMs": 1704400000000i64, "status": "plantowatch", "statusUpdatedAt": 1704400000000i64}
        ],
        "deltaCursorEventId": 3,
        "deltaInitialized": true,
        "pendingUpsertKeys": [
            {"content_id": "tt-p2-item", "content_type": "movie"}
        ],
        "snapshotVersion": 1
    })
}

/// Step-5 store (main §6.1 scenario): library payloads are JSON
/// strings under `library_payload_<profileId>` in `nuvio_library`.
fn write_step5_fixture(dir: &Path) {
    let library_doc = serde_json::json!({
        "library_payload_1": library_payload_1().to_string(),
        "library_payload_2": library_payload_2().to_string(),
    });
    std::fs::write(
        dir.join("nuvio_library.json"),
        serde_json::to_string_pretty(&library_doc).expect("library fixture json"),
    )
    .expect("write library fixture");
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
    write_step4_fixture(&legacy_dir);
    write_step5_fixture(&legacy_dir);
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

    // CW preferences + resume prompt load through their
    // repositories (step 4; ""-prefix importer keys land verbatim).
    let cw1 = cw_repo_for(store.clone(), 1);
    cw1.ensure_loaded().await.expect("load cw p1");
    let cw_token = cw1.token();
    let snap = cw1.snapshot();
    assert!(!snap.is_visible);
    assert_eq!(snap.style, ContinueWatchingSectionStyle::Wide);
    assert!(!snap.up_next_from_furthest_episode);
    assert!(!snap.use_episode_thumbnails);
    assert!(!snap.show_unaired_next_up);
    assert!(!snap.show_premieres_in_cw);
    assert!(snap.blur_next_up);
    assert_eq!(
        snap.dismissed_next_up_keys,
        ["tt-other".to_string(), "tt-show".to_string()]
            .into_iter()
            .collect(),
        "dismissed keys normalized on load (trim, cut at |, drop blanks)"
    );
    assert!(!snap.show_resume_prompt_on_launch);
    assert_eq!(snap.sort_mode, ContinueWatchingSortMode::StreamingStyle);
    assert_eq!(snap.click_action, ContinueWatchingClickAction::Details);

    let cw2 = cw_repo_for(store.clone(), 2);
    cw2.ensure_loaded().await.expect("load cw p2");
    assert_eq!(cw2.snapshot().style, ContinueWatchingSectionStyle::Poster);
    assert!(cw2.snapshot().is_visible, "absent fields take Kotlin defaults");
    assert_eq!(
        cw2.snapshot().dismissed_next_up_keys,
        ["tt-p2".to_string()].into_iter().collect()
    );

    let cw3 = cw_repo_for(store.clone(), 3);
    cw3.ensure_loaded().await.expect("load cw p3");
    assert!(cw3.snapshot().is_visible);
    assert_eq!(cw3.snapshot().style, ContinueWatchingSectionStyle::Card);
    assert_eq!(cw3.snapshot().sort_mode, ContinueWatchingSortMode::Default);
    assert_eq!(cw3.snapshot().click_action, ContinueWatchingClickAction::Stream);
    assert!(cw3.snapshot().dismissed_next_up_keys.is_empty());

    let resume1 = resume_repo_for(store.clone(), 1);
    assert!(resume1.was_in_player().await.expect("resume p1 was"));
    assert_eq!(
        resume1
            .last_player_video_id()
            .await
            .expect("resume p1 id")
            .as_deref(),
        Some("tt-show:1:1")
    );
    let resume2 = resume_repo_for(store.clone(), 2);
    assert!(!resume2.was_in_player().await.expect("resume p2 was"));
    assert_eq!(
        resume2
            .last_player_video_id()
            .await
            .expect("resume p2 id")
            .as_deref(),
        Some("tt-other-movie")
    );
    let resume3 = resume_repo_for(store.clone(), 3);
    assert!(!resume3.was_in_player().await.expect("resume p3 was"));
    assert_eq!(resume3.last_player_video_id().await.expect("resume p3 id"), None);

    // Library loads through the repository (step 5): imported rows,
    // completeProfileLoad pending-key filtering, delta bookkeeping,
    // and profile isolation.
    let lib1 = library_repo_for(store.clone(), 1);
    lib1.ensure_loaded().await.expect("load library p1");
    let lib_token = lib1.token();
    assert!(lib1.is_saved("tt-show", Some("series")), "imported library row");
    assert!(lib1.is_saved("tt-movie", Some("movie")));
    assert!(!lib1.is_saved("tt-gone", Some("movie")), "pending-delete row removed on load");
    assert!(!lib1.is_saved("tt-p2-item", Some("movie")), "profile isolation");
    let show = lib1.find("tt-show", "series").expect("library show");
    assert_eq!(show.status, Some(TrackingListStatus::Watching));
    assert_eq!(show.status_updated_at_epoch_ms, 1_704_500_000_000);
    let lib_snap = lib1.snapshot();
    assert_eq!(lib_snap.delta_cursor_event_id, 7, "delta cursor carried");
    assert!(lib_snap.delta_initialized);
    assert_eq!(lib_snap.snapshot_version, 1);
    assert!(!lib_snap.needs_snapshot());
    assert_eq!(lib_snap.pending_upsert_keys.len(), 1, "ghost upsert filtered on load");
    assert_eq!(lib_snap.pending_upsert_keys[0].content_id, "tt-show");
    assert_eq!(lib_snap.pending_delete_keys.len(), 1);
    assert_eq!(lib_snap.pending_delete_keys[0].content_id, "tt-gone");
    assert!(
        lib_snap.sections.iter().any(|s| s.media_type == "local:status:watching"),
        "status sections published: {:?}",
        lib_snap.sections
    );

    let lib2 = library_repo_for(store.clone(), 2);
    lib2.ensure_loaded().await.expect("load library p2");
    assert!(lib2.is_saved("tt-p2-item", Some("movie")));
    assert!(!lib2.is_saved("tt-show", Some("series")), "profile isolation");
    assert_eq!(lib2.snapshot().delta_cursor_event_id, 3);
    let lib3 = library_repo_for(store.clone(), 3);
    lib3.ensure_loaded().await.expect("load library p3");
    assert!(lib3.snapshot().items.is_empty() && lib3.is_loaded());
    assert!(lib3.snapshot().needs_snapshot(), "absent payload needs first snapshot");

    // Profile 2's raw library payload, captured before any profile-1
    // library edit (byte-identical check after the restart below).
    let lib_p2_raw_before = store
        .get(&library_payload_key(2))
        .await
        .expect("read library p2 raw")
        .expect("library p2 payload present");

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

    // CW/resume mutations through the repositories.
    cw1.add_dismissed_next_up_key(&cw_token, "tt-ruvio-edit")
        .await
        .expect("add dismissed");
    cw1.set_sort_mode(&cw_token, ContinueWatchingSortMode::SplitUpcoming)
        .await
        .expect("set sort mode");
    resume1.mark_player_entered("tt-brand-new").await.expect("entered");
    resume2.mark_player_exited_normally().await.expect("exited");

    // Library mutations through the repository (step 5): save a new
    // row, remove an imported row.
    let new_lib_item = ruvio_models::LibraryItem {
        id: "tt-new".to_string(),
        media_type: "movie".to_string(),
        name: "New Lib Movie".to_string(),
        ..Default::default()
    };
    lib1.save(&lib_token, &new_lib_item).await.expect("save library item");
    assert_eq!(
        lib1.remove(&lib_token, "tt-movie", "movie").await.expect("remove library item"),
        1
    );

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

    // CW/resume edits survive the restart.
    let cw1b = cw_repo_for(store2.clone(), 1);
    cw1b.ensure_loaded().await.expect("reload cw p1");
    assert_eq!(
        cw1b.snapshot().sort_mode,
        ContinueWatchingSortMode::SplitUpcoming
    );
    assert!(cw1b.snapshot().dismissed_next_up_keys.contains("tt-ruvio-edit"));
    assert!(
        cw1b.snapshot().dismissed_next_up_keys.contains("tt-show"),
        "imported dismissed keys intact"
    );
    let resume1b = resume_repo_for(store2.clone(), 1);
    assert_eq!(
        resume1b
            .last_player_video_id()
            .await
            .expect("resume restart id")
            .as_deref(),
        Some("tt-brand-new")
    );
    let resume2b = resume_repo_for(store2.clone(), 2);
    assert!(!resume2b.was_in_player().await.expect("resume restart was"));
    assert_eq!(
        resume2b
            .last_player_video_id()
            .await
            .expect("resume restart id2"),
        None,
        "exited-normally removal persisted"
    );

    // Library edits survive the restart; profile 2 untouched.
    let lib1b = library_repo_for(store2.clone(), 1);
    lib1b.ensure_loaded().await.expect("reload library p1");
    assert!(lib1b.is_saved("tt-new", Some("movie")), "library save survived restart");
    assert!(!lib1b.is_saved("tt-movie", Some("movie")), "library remove survived restart");
    assert!(lib1b.is_saved("tt-show", Some("series")), "imported library row intact");
    let lib_p2_raw_after = store2
        .get(&library_payload_key(2))
        .await
        .expect("read library p2 raw after")
        .expect("library p2 payload present after");
    assert_eq!(lib_p2_raw_after, lib_p2_raw_before, "profile-1 library edits never touch profile-2 bytes");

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
    let cw1c = cw_repo_for(store2.clone(), 1);
    cw1c.ensure_loaded().await.expect("cw after re-import");
    assert_eq!(
        cw1c.snapshot().sort_mode,
        ContinueWatchingSortMode::SplitUpcoming,
        "CW edit wins over re-import"
    );
    assert!(cw1c.snapshot().dismissed_next_up_keys.contains("tt-ruvio-edit"));
    let resume1c = resume_repo_for(store2.clone(), 1);
    assert_eq!(
        resume1c
            .last_player_video_id()
            .await
            .expect("resume after re-import")
            .as_deref(),
        Some("tt-brand-new"),
        "resume edit wins over re-import"
    );
    let resume2c = resume_repo_for(store2.clone(), 2);
    assert_eq!(
        resume2c.last_player_video_id().await.expect("resume after re-import 2"),
        None,
        "cleared resume id stays deleted (tombstone)"
    );
    let lib1c = library_repo_for(store2.clone(), 1);
    lib1c.ensure_loaded().await.expect("library after re-import");
    assert!(lib1c.is_saved("tt-new", Some("movie")), "library edit wins over re-import");
    assert!(!lib1c.is_saved("tt-movie", Some("movie")), "library delete stays deleted");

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

    // CW payload: unknown fields are dropped on rewrite, exactly
    // as Kotlin's codec behaves (no `extra` retention for this store).
    let cw_raw = store2
        .get(&continue_watching_preferences_payload_key(1))
        .await
        .expect("read cw raw")
        .expect("cw payload present");
    assert!(
        !cw_raw.contains("futureCwField"),
        "unknown CW fields dropped on rewrite (Kotlin parity): {cw_raw}"
    );

    // Library payload: unknown top-level/item fields and delta
    // bookkeeping survive decode→persist→reload; items persisted
    // sorted by savedAt desc; pending keys reflect the edits.
    let library_raw = store2
        .get(&library_payload_key(1))
        .await
        .expect("read library raw")
        .expect("library payload present");
    let library_value: serde_json::Value =
        serde_json::from_str(&library_raw).expect("parse library raw");
    assert_eq!(library_value["futureTopField"], serde_json::json!("keep-me-library"));
    assert_eq!(library_value["deltaCursorEventId"], serde_json::json!(7), "delta cursor preserved");
    assert_eq!(library_value["deltaInitialized"], serde_json::json!(true));
    assert_eq!(library_value["snapshotVersion"], serde_json::json!(1));
    let library_items = library_value["items"].as_array().expect("library items");
    assert_eq!(
        library_items[0]["id"],
        serde_json::json!("tt-new"),
        "items persisted sorted by savedAt desc (newest first)"
    );
    let show_item = library_items
        .iter()
        .find(|i| i["id"] == "tt-show")
        .expect("library show item");
    assert_eq!(show_item["futureItemField"], serde_json::json!(true), "unknown item field");
    let pending_upserts = library_value["pendingUpsertKeys"].as_array().expect("pending upserts");
    assert!(
        pending_upserts.iter().any(|k| k["content_id"] == "tt-new"),
        "save queued a pending upsert: {pending_upserts:?}"
    );
    let pending_deletes = library_value["pendingDeleteKeys"].as_array().expect("pending deletes");
    assert!(
        pending_deletes.iter().any(|k| k["content_id"] == "tt-movie"),
        "remove queued a pending delete: {pending_deletes:?}"
    );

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

/// Step-4 rerun scenario (design Appendix A Q1 obligation): an
/// install already migrated by an earlier build — when the CW
/// preferences / resume-prompt stores were still unmapped — must
/// import those stores on rerun WITHOUT overwriting newer Ruvio
/// edits. Profile 1 was edited in Ruvio before the stores were
/// ever imported (its keys are manifest-foreign, hence preserved);
/// profile 2 was untouched (legacy values import on rerun).
#[tokio::test]
async fn already_migrated_install_imports_new_stores_on_rerun_without_overwriting_ruvio_edits() {
    let tmp = TempDir::new();
    let legacy_dir = tmp.file("legacy");
    // Earlier-build legacy dir: no CW/resume files (they were
    // unmapped then, so nothing to import).
    write_legacy_fixture(&legacy_dir);

    let secure: Arc<dyn SecureStore> = Arc::new(InMemorySecureStore::default());
    let target: Arc<dyn KeyValueStore> = Arc::new(ruvio_storage::MemoryStore::new());
    let report = import_legacy_dir(&legacy_dir, target.as_ref(), secure.as_ref())
        .await
        .expect("first import");
    assert!(report.complete, "mapped-only dir completes: {report:?}");

    let store = wrapped(target.clone(), secure.clone());

    // Ruvio edits profile 1 before the stores were ever imported.
    let cw1 = cw_repo_for(store.clone(), 1);
    cw1.ensure_loaded().await.expect("cw load");
    let cw_token = cw1.token();
    cw1.set_style(&cw_token, ContinueWatchingSectionStyle::Poster)
        .await
        .expect("ruvio style");
    cw1.add_dismissed_next_up_key(&cw_token, "tt-ruvio")
        .await
        .expect("ruvio dismissed");
    let resume1 = resume_repo_for(store.clone(), 1);
    resume1
        .mark_player_entered("tt-ruvio-video")
        .await
        .expect("ruvio entered");

    // The legacy dir gains the CW/resume files; the step-4
    // importer now maps them and the rerun completes.
    write_rerun_step4_files(&legacy_dir);
    let report2 = import_legacy_dir(&legacy_dir, target.as_ref(), secure.as_ref())
        .await
        .expect("rerun import");
    assert!(report2.complete, "rerun completes: {report2:?}");

    // Profile 1: newer Ruvio edits win over the legacy values.
    let cw1b = cw_repo_for(store.clone(), 1);
    cw1b.ensure_loaded().await.expect("cw reload");
    assert_eq!(
        cw1b.snapshot().style,
        ContinueWatchingSectionStyle::Poster,
        "Ruvio style preserved (legacy said Wide)"
    );
    assert!(cw1b.snapshot().dismissed_next_up_keys.contains("tt-ruvio"));
    assert!(!cw1b.snapshot().dismissed_next_up_keys.contains("tt-legacy"));
    let resume1b = resume_repo_for(store.clone(), 1);
    assert!(resume1b.was_in_player().await.expect("resume was"));
    assert_eq!(
        resume1b
            .last_player_video_id()
            .await
            .expect("resume id")
            .as_deref(),
        Some("tt-ruvio-video"),
        "Ruvio resume state preserved (legacy said false/tt-legacy:1:1)"
    );

    // Profile 2: untouched in Ruvio — legacy values import on rerun.
    let cw2 = cw_repo_for(store.clone(), 2);
    cw2.ensure_loaded().await.expect("cw2 load");
    assert_eq!(cw2.snapshot().style, ContinueWatchingSectionStyle::Wide);
    assert!(cw2.snapshot().dismissed_next_up_keys.contains("tt-p2-legacy"));
    let resume2 = resume_repo_for(store.clone(), 2);
    assert!(resume2.was_in_player().await.expect("resume2 was"));
    assert_eq!(
        resume2
            .last_player_video_id()
            .await
            .expect("resume2 id")
            .as_deref(),
        Some("tt-p2-video")
    );
}
