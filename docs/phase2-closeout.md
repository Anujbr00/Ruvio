# Phase 2 close-out inventory

Status of every item in the approved design (`docs/phase2-design.md`,
amended with D1–D7 + G1–G3) as of the final Phase 2 commit.
Statuses: **Done** / **Deferred** (designed, intentionally postponed
with reason) / **Not started**.

## §1.1 HTTP client trait (`ruvio-net`)

- `HttpClient` trait + `RequestOptions` + `HttpError`: **Done**
  (defaults from Kotlin citations: 1 MiB raw cap, 60 s transport).
- `ReqwestHttpClient` (per-call timeout, bounded reads, atomic
  `download_to_file`): **Done**.
- `MockHttpClient` behind `test-support`: **Done**.
- Subtitles migrated (`load_addon_subtitles`, `SubtitleDownloader`
  onto `dyn HttpClient`; direct `reqwest` dep dropped): **Done**.
- **Addons migration: Not started.** `AddonHttpClient`
  (`crates/ruvio-addons/src/lib.rs`) still owns a private
  `reqwest::Client` (30 s timeout).
- **Remaining `Client::builder()` sites: Not started.** ~21 sites
  outside `ruvio-net` (addons, debrid, downloads, metadata,
  player skip ×2, plugins ×2, servers ×3, tracking ×4, …) still
  build private clients; crate-by-crate migration remains.

## §1.2 Storage trait + SQLite

- Trait extensions `keys_with_prefix` / `put_many`: **Done**.
- `SqliteStore` (rusqlite `bundled`, schema v1 `meta`+`kv`, WAL):
  **Done**; Android arm64-v8a cross-build verified in CI.
- Composition-root backend selection (`storage_backend` flag):
  **Not started.** `AppConfig` has no backend switch; `RuvioApp::open`
  always opens `JsonFileStore`.
- Default flip JSON→SQLite: **Deferred** by D7 (JSON stays default
  through Phase 2; flip only after gates pass in production).

## §1.3 SecureStore

- Impls moved `ruvio-app` → `ruvio-storage`
  (`FileSecureStore`, `InMemorySecureStore`; app re-exports): **Done**.
- OS keyring / Keystore / Keychain impls: **Deferred** — D6 release
  gate. `FileSecureStore` is flagged development-only plaintext in
  code docs; no `keyring` dependency exists yet.
- Lossless layer: `RehydratingStore` (extract-on-put,
  stitch-on-read, tombstoned deletes) is what `RuvioApp::open`
  hands out as the kv store: **Done** (hardening rounds).

## §1.4 Settings / config

- No Settings trait (D5 kept): **Done** (decision).
- Typed per-domain settings modules over KV, starting with player
  settings (`PlayerSettingsStorage` port): **Not started.** No
  `settings_player_v1` module exists; only the `SubtitleStyleState`
  model from earlier phases.
- Single injection point: **Done** — `RuntimeConfigs::from_env_map`
  / `AppFeaturePolicy::from_env_map` seams; `AppConfig.config_overrides`
  applied over process env in `RuvioApp::open` (tested via FFI-style JSON).

## §1.5 Clock (`ruvio-config`)

- `Clock` trait + `SystemClock` + `ManualClock`: **Done** (tested).
- Call-site migration: **Deferred / in progress.** 1 consumer wired
  (`discover_servers` latency via `discover_servers_with_clock`).
  ~23 direct `SystemTime::now`/`Instant::now` logic sites remain
  (auth device-link, party, player, plugins runtime, usenet client,
  + migration salt seed). Crate-by-crate migration continues with
  each crate's tests as the safety net.

## §1.6 Logging

- `tracing-subscriber` workspace dep; init once at composition root
  (`ruvio-app::init_logging`, `RUVIO_LOG`, called from `open`): **Done**.
- `redacted()` helper in `ruvio-net`: **Done** (tested).
- Capture-layer test (hand-rolled writer + `with_default`): **Done**.
- Library-wide emit coverage: **Deferred.** 9 emit sites today
  (app open, migration complete/corrupt); libraries otherwise silent.

## §3 SQLite sub-plan

- Engine (D1 rusqlite bundled): **Done**.
- Schema v1 (`meta` + `kv`): **Done**.
- Importer (JSON store docs + `ruvio-kv.json`; execution model =
  direct resumable import with plan-first manifest — deviation from
  the §3.3 temp-DB sketch justified in the design amendments):
  **Done** for core formats.
- Shell-time sources: Android SharedPreferences **XML extraction**
  (shell feeds JSON docs to the same importer): **Not started**
  (shell phase). **iOS UserDefaults source: Not started** — cannot
  be detected from core (no files); iOS sync is **blocked** until
  migration state is `complete` (forced in `ruvio-sync` gate +
  `assert_sync_allowed_for_platform`) pending an FFI bridge.
- Contract tests on Memory/JsonFile/Sqlite: **Done**.
- Migration tests (interrupted/rerun/corrupt/changed-source/
  delete-rename/restart/dirty-preservation): **Done** (+ hardening
  rounds 1–3: value-level secrets, legacy-presence gate, lossless
  markers, tombstones, missing-secret errors, sync payload scan).
- Perf sanity (10k puts SQLite vs JsonFile, record-only): **Not
  started** (explicitly non-gating in §3.4).

## §4 Subtitle offline tests

- Loader + downloader offline tests (mock, loopback real client,
  temp dirs): **Done** (8 tests in `crates/ruvio-subtitles/tests/offline.rs`).
- Cap alignment follow-up: loader capped at Kotlin's 16 MiB Android
  text ceiling (`ApiHttpClient.kt:10`); `download_to_file` uncapped
  per `SubtitleFileCache.android.kt:88-97` streaming; in-memory
  `download()` proposed 16 MiB cap. **Done** with citations; design
  doc constants table corrected.

## Gates & decisions

- **G1 sync-block: Done.** Persisted `migration_state`; every
  `ruvio-sync` push/delete checks before any RPC; blocks on
  failed/incomplete, on unimported legacy data, and on iOS;
  survives restart (tested by reopening stores).
- **G2 secrets-never-in-kv: Done.** Key classification + deep value
  scan (nested JSON, URL userinfo/query) + runtime extraction in
  `RehydratingStore`; missing-secret reads error out; sync payloads
  are marker-scanned and refused before sending.
- **G3 completeness: Done as a rule.** 17 unmapped stores listed
  (`UNMAPPED_STORES`); any unmapped store file blocks `complete`.
  Declaring stores droppable: **Deferred** (none declared; needs
  per-store justification in a later phase).
- **D1** rusqlite bundled: Done. **D2** per-call `RequestOptions`:
  Done. **D3** `tracing-subscriber`: Done. **D4** hand-rolled
  mock/tempdir/loopback: Done. **D5** no Settings trait: Done
  (decision; typed modules deferred per §1.4). **D6** plaintext
  `FileSecureStore` dev-only: Done as flagged constraint (keyring
  impl deferred to release gate). **D7** JSON default: Done
  (flip deferred).

## §5 sequencing acceptance

- Existing tests green at each step + new offline tests: **Done**
  (162 at Phase 1 close → final Phase 2 total in report).
- No network beyond loopback in tests: **Done**.
- Kotlin tree untouched: **Done** (`git diff <pin> -- composeApp` empty).
- §5 steps: 1 logging mostly done (emit coverage deferred);
  2 clock trait done (sites deferred); 3 HTTP trait + subtitles
  done (addons/remaining sites not started); 4 storage extensions
  + secure move done; 5 SQLite sub-plan done except backend flag,
  default flip (D7-deferred) and perf sanity; 6 player settings
  not started, config injection done.

## §6 Non-goals (respected, out of Phase 2 scope)

UniFFI/JNI bridging, UI/shell code, Android Keystore / iOS Keychain
implementations, typed SQL tables beyond `kv` v1, iOS UserDefaults
migration source, HTTP/2 / connection-pool tuning. None were started.

## Release blockers (recorded at Phase 3 opening)

Secure OS secret storage (RB-1) and SharedPreferences extraction
(RB-2) are recorded as **release blockers** in
`docs/release-blockers.md`. Both were Phase 2 deferrals by
design; neither blocks offline development, and both must be
resolved before any public release.
