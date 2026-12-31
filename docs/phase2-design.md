# Phase 2 design — core traits, SQLite storage, offline tests

Status: **DESIGN ONLY, awaiting approval** (2026-12-31). No code in this
document is implemented. Baseline: NuvioMobile pin `e21694a` (verified
identical, see plan baseline). Scope per build plan v3: core crates and
FFI only, no UI, Kotlin app untouched, every replacement behind a trait
so it can be switched off, nothing claimed working until `cargo test`
passes on real output. Current suite: 162 passed / 0 failed / 0 ignored.

---

## 1. Traits

### 1.1 HTTP client — new trait in `ruvio-net`

Today: ~20 sites build their own `reqwest::Client` with per-crate
timeouts (`Client::builder()` in addons, debrid, downloads, metadata,
player/skipper, plugins, servers ×3, subtitles ×2, tracking ×3, net).
`ruvio-net::HttpCore` exists but is Supabase-backend-specific (server
configuration, access token, rate-limit coordinator) and most crates
don't use it. `load_addon_subtitles` builds a throwaway client per call;
`SubtitleDownloader` owns its client. Neither has any caller outside
`ruvio-subtitles` yet, so this migration is cheap now.

Proposed trait (design sketch):

```rust
#[async_trait]
pub trait HttpClient: Send + Sync {
    async fn get_text(&self, url: &str, opts: &RequestOptions) -> Result<String, HttpError>;
    async fn get_bytes(&self, url: &str, opts: &RequestOptions) -> Result<Vec<u8>, HttpError>;
    async fn post_json(&self, url: &str, body: &serde_json::Value, opts: &RequestOptions)
        -> Result<serde_json::Value, HttpError>;
    async fn download_to_file(&self, url: &str, dest: &Path, opts: &RequestOptions)
        -> Result<(), HttpError>;
}

pub struct RequestOptions {
    pub timeout: Duration,          // per call: loader passes 10s (Kotlin withTimeoutOrNull), downloader 30s
    pub max_bytes: usize,           // default 1 MiB, mirroring Kotlin DefaultRawHttpResponseMaxBytes
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("http status {0}")] Status(u16),
    #[error("timeout")] Timeout,
    #[error("connect: {0}")] Connect(String),
    #[error("body: {0}")] Body(String),
    #[error("io: {0}")] Io(#[from] std::io::Error),
}
```

- One default impl: `ReqwestHttpClient` in `ruvio-net`, built on the
  existing bounded-read helper (`read_bounded`). The app graph holds a
  single `Arc<dyn HttpClient>`; crates stop constructing clients.
- `HttpCore` (Supabase backend) keeps its own path (token + rate-limit
  state); it may implement `HttpClient` later — not required now.
- Signature changes: `load_addon_subtitles(requests, http: &dyn HttpClient)`,
  `SubtitleDownloader::new(http: Arc<dyn HttpClient>)`. Per-call timeout
  in `RequestOptions` (decision D2 below) so the loader's 10s Kotlin
  semantics stay at the loader, not buried in a client builder.
- Test double: `MockHttpClient` (route table, recorded requests,
  per-route delay/error) behind a `test-support` feature in `ruvio-net`.
- Migration order: subtitles (enables §4 tests) → addons (`AddonClient`
  already has a `with_client` seam; change field type) → remaining
  `Client::builder()` sites crate by crate. No behavior change: same
  timeouts via `RequestOptions`, same status handling (non-2xx → error
  variant, which the loader already maps to empty per request).

### 1.2 Storage — trait exists, add SQLite impl + small extensions

Today (`ruvio-storage`, already the contract everywhere):

- `KeyValueStore` (`Send + Sync`, async): `get/put/remove/clear/keys`
  plus JSON helpers (`get_json`/`put_json`/`get_json_value`/`put_json_value`).
- Impls: `MemoryStore` (tests), `JsonFileStore` (one JSON file, whole-file
  rewrite per mutation — mirrors Android filesDir behavior, O(n) per write).
- Consumers already take `Arc<dyn KeyValueStore>`: `ruvio-app` graph,
  auth, downloads, plugins repository, profiles, updater. **No caller
  changes needed for a new impl.**

Phase 2 changes (no trait breakage):

- Add default helpers: `keys_with_prefix(prefix)` (filter over `keys()`),
  `put_many(pairs)` (looped default) — enough for migration + cleaner.
- Add `SqliteStore` impl behind the same trait (§3 sub-plan).
- Composition root (`ruvio-app::open`) selects backend by config:
  `storage_backend = json | sqlite` (default `json` until §3 migration
  is proven, then flip; both remain selectable).

### 1.3 Secret store — trait exists, relocate impls, add OS keyring later

Today: `SecureStore` trait in `ruvio-storage` (get/put/remove/clear_all);
impls live in `ruvio-app`: `FileSecureStore` (JSON file, 0600 perms on
Unix, atomic rename — plaintext at rest) and `InMemorySecureStore`
(tests). `ruvio-app` and `ruvio-auth` consume `Arc<dyn SecureStore>`.
Kotlin today is weaker (AuthStorage = plain SharedPreferences), so the
Rust trait is already ahead.

Phase 2 changes:

- Move both impls from `ruvio-app` into `ruvio-storage` (cohesion; app
  graph keeps re-exporting paths during transition or updates callers).
- Add desktop OS-keyring impl (`keyring` crate — not a dependency today;
  add only if desktop shell is in scope) before any production use of
  `FileSecureStore` for real credentials; until then flag plaintext risk
  in the app graph docs (decision D6).
- Android Keystore / iOS Keychain impls stay behind the future shell
  bridge (plan: UniFFI phase) — trait is ready, no core change then.

### 1.4 Settings / config — no new trait; typed layer + one injection point

Today: static config lives in `ruvio-config` (`ServerConfiguration`,
`AppFeaturePolicy`, `RuntimeConfigs`, all `from_env()`; only 3 call
sites, in `ruvio-app` + `ruvio-config` itself). Persisted settings have
**no trait and no port yet**: domain code uses `KeyValueStore` JSON
helpers directly; the big one (Kotlin `PlayerSettingsRepository` /
`PlayerSettingsStorage`, prefs file `nuvio_player_settings`) is not
ported — Rust has only the `SubtitleStyleState` model.

Design decision: **do not add a Settings trait.** Persistence already
goes through `KeyValueStore::get_json/put_json`. Phase 2 adds per-domain
typed settings modules over that (versioned keys, e.g.
`settings_player_v1`, serde defaults merging for forward compatibility),
starting with player settings (keys enumerated from the Kotlin actual).
Static config refactor: `from_env()` called once in `ruvio-app::open`,
result injected by value (the graph already does this for `HttpCore`);
`ruvio-config` gains a `from_env_map` seam if tests need it. Clock (§1.5)
is injected the same way wherever `updated_at`/expiry is written.

### 1.5 Clock — new trait in `ruvio-config`

Today: 36 `SystemTime::now`/`Instant::now` sites across auth
(device-link), config, party, player, plugins runtime, usenet client
(among others). Precedent: `ruvio-net` retry helpers already take
`now_epoch_ms` as a parameter (pure, clock-free).

```rust
pub trait Clock: Send + Sync {
    fn now_epoch_ms(&self) -> i64;
    fn monotonic_ms(&self) -> u64;
}
pub struct SystemClock;                       // SystemTime + Instant base
pub struct ManualClock { /* atomics, settable */ }  // tests
```

- `ManualClock` (set/advance) makes token expiry, cooldowns and
  cache TTLs deterministically testable offline.
- Async sleeps/timeouts stay on `tokio::time` (monotonic scheduling is
  the runtime's job; `Clock` is for wall/monotonic *reads* in logic).
- Migration: constructor-inject `Arc<dyn Clock>` at the ~36 sites,
  crate by crate with their existing tests as the safety net.

### 1.6 Logging — `tracing` facade, subscriber at the root only

Today: `tracing = "0.1"` is a workspace dependency but effectively
unused (0 `println!`/`eprintln!`, 1 `tracing::` hit). Greenfield.

- Libraries emit `tracing::{info,warn,error,debug}!` only; never install
  subscribers, never log secrets (explicit `redacted()` helper for
  tokens/URLs with credentials).
- One subscriber installed at the composition root:
  `ruvio-app::init_logging(filter)` using `tracing-subscriber`
  (`env-filter` feature; **new workspace dep** — CI resolves online,
  note in D3). FFI/shell later calls the same init.
- Tests: hand-rolled capturing `Layer` collecting formatted events into
  `Arc<Mutex<Vec<String>>>`, installed per-test via
  `tracing::subscriber::with_default` — no `tracing-test` dep needed.

---

## 2. Existing code map — who does what today, what changes

| Area | Today | Phase 2 change |
|---|---|---|
| HTTP clients | ~20 `reqwest::Client::builder()` sites; `HttpCore` (Supabase-only) in `ruvio-net`, owned by `ruvio-app` | New `HttpClient` trait + `ReqwestHttpClient` in `ruvio-net`; app graph holds `Arc<dyn HttpClient>`; migrate sites crate-by-crate (subtitles first) |
| Subtitle loading | `load_addon_subtitles` builds own client, 10s timeout (`ruvio-subtitles`) | Takes `&dyn HttpClient`; timeout via `RequestOptions` |
| Subtitle download | `SubtitleDownloader` owns reqwest client, 30s | Takes `Arc<dyn HttpClient>`; `download_to_file` via trait |
| Storage | `KeyValueStore` trait; `MemoryStore`, `JsonFileStore` (whole-file rewrite); consumers take `Arc<dyn _>` | Trait extensions (`keys_with_prefix`, `put_many`); add `SqliteStore` (§3); backend selected in `ruvio-app::open` |
| Secrets | `SecureStore` trait; `FileSecureStore` (plaintext JSON, 0600) + `InMemorySecureStore` in `ruvio-app` | Move impls to `ruvio-storage`; keyring impl later; shells bridge later |
| Settings/config | `ruvio-config` statics (`from_env`, 3 sites); persisted settings via KV JSON, player settings unported | One injection point in app graph; per-domain typed settings modules (player first) |
| Clock | 36 scattered `SystemTime`/`Instant::now` sites in ≥6 crates | `Clock` trait + `SystemClock`/`ManualClock`; inject per crate |
| Logging | `tracing` dep present, ~unused; no subscriber | `tracing-subscriber` dep; init at root; capture layer for tests |

---

## 3. Sub-plan: SQLite storage rewrite

Separate sub-plan inside Phase 2, per build plan ("The Rust module is a
rewrite, not a port… Give it its own phase inside phase 2").

### 3.1 Engine choice

**rusqlite with the `bundled` feature** (decision D1). Reasons: sync API
fits behind the existing async trait via a short-held `Mutex<Connection>`
(or `spawn_blocking` at the trait boundary — decide at implementation by
measuring contention; v1: `Mutex<Connection>`); no compile-time database
(sqlx rejected: needs `DATABASE_URL`/offline cache and async-everywhere
for no benefit at this scale); `bundled` compiles SQLite from source so
the Android `cargo-ndk` job needs no system library and no NDK-side
setup. Add `rusqlite` only to `ruvio-storage`. `r2d2` pool rejected for
v1 (single-writer app; revisit only if profiling demands).

### 3.2 Schema v1 (1:1 with today's trait)

```sql
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- meta: schema_version=1, migrated_from=<report>, created_with=...
CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000; PRAGMA synchronous=NORMAL;
```

`kv` mirrors `KeyValueStore` exactly (values are already JSON text), so
v1 is a pure backend swap with zero semantic change and trivial
rollback. Typed per-domain tables (library items, addon manifest cache,
settings) are a later increment once a caller actually needs queries —
explicitly out of v1 scope.

### 3.3 Migrating existing Kotlin JSON documents

Source inventory (measured): ~50 `expect object *Storage` in
commonMain. Android actuals persist to **SharedPreferences** (one prefs
file per store, e.g. `nuvio_player_settings`), values typed
string/bool/int/float/string-set via `encodeSync*` helpers; larger
stores keep JSON text in string prefs. Rust keys are one flat,
prefixed namespace (`library_42`, `settings_…`, … — the
`LocalAccountDataCleaner` prefix list is the kind inventory).

Importer design (pure function, offline-testable):

```rust
pub async fn migrate_legacy_dir(legacy_dir: &Path, db_path: &Path)
    -> Result<MigrationReport, MigrationError>
// MigrationReport { store_counts: BTreeMap<String, usize>, skipped: Vec<String> }
```

Migration happens at **shell time** (only shells can see real app data
dirs); Phase 2 core delivers the importer + fixtures. Algorithm:

1. Open destination DB in a temp path; `BEGIN`.
2. For each legacy store (enumerated mapping table derived from the
   Kotlin actuals: prefs file → Rust key prefix): parse values by shape —
   string prefs copied verbatim (JSON documents, the bulk of the data);
   string-set prefs → JSON array text; bool/int/float scalar prefs →
   encoded via per-store mapping functions into the Rust typed-settings
   JSON (only where the Rust port defines that shape; initially player
   settings). Keys already present are skipped (idempotent re-runs).
3. Write `meta.migrated_from` with per-store counts; `COMMIT`; verify
   row counts; rename temp DB into place. Legacy files untouched
   (read-only source). Any failure → discard temp DB, composition root
   falls back to `JsonFileStore` (trait swap) — app never loses data.
4. iOS source (UserDefaults dictionaries) adapts at shell phase behind
   the same importer entry the bridge feeds; not Phase 2 core scope.

### 3.4 Tests (all offline)

- Trait contract suite run against all three impls (Memory, JsonFile,
  Sqlite): roundtrip, overwrite, remove, clear, keys, prefix listing,
  JSON helpers, cleaner wipe. File-backed runs use a tempdir helper.
- Migration tests with synthetic legacy fixtures (fabricated from the
  Kotlin actuals' formats): JSON-string prefs copied verbatim, typed
  scalars mapped, idempotent second run, corrupt store file → error +
  no partial DB, fallback signal asserted.
- Perf sanity (not assertive): 10k kv puts on SQLite vs JsonFileStore
  whole-file rewrite — record numbers, no CI gate.

### 3.5 Sequencing within the sub-plan

dep add → `SqliteStore` behind trait (callers unchanged) → contract
tests green on all impls → importer + migration tests → app-graph
backend selection flag (`storage_backend`) defaulting to `json` →
flip default after one clean CI cycle. Rollback at every step is the
config flag. Watch-outs: first bundled-SQLite compile on the Android
job (C compile, minutes; rust-cache key bump), WAL files alongside DB
(shell data-dir handling), corrupt-DB policy (rename aside + fallback
above).

---

## 4. Offline tests: `load_addon_subtitles` + downloader

Prerequisite: §1.1 trait. Both targets today are untestable offline
(self-built reqwest clients) and have no callers outside
`ruvio-subtitles`.

### 4.1 Mock transport

`MockHttpClient` in `ruvio-net` (`test-support` feature):

- Routes: `(method, url) → CannedResponse { status, headers, body }`,
  plus scripted error (connect fail) and per-route delay.
- Honors `RequestOptions::timeout` (delay > timeout → `HttpError::Timeout`)
  and `max_bytes` (oversize body → `HttpError::Body`).
- Records every request `(method, url, headers)` for assertions.

### 4.2 `load_addon_subtitles` tests (`crates/ruvio-subtitles/tests/offline.rs`)

1. 200 + valid JSON → parsed subtitles, flattened in request order.
2. HTTP 500 on one request → empty for it, others unaffected.
3. Malformed JSON body → empty (loader catches per request).
4. Connect error → empty.
5. Slow route (delay > option timeout) → empty, others still return.
6. Recorded requests match the `SubtitleAddonRequest` URLs exactly.

### 4.3 Downloader tests

Against `MockHttpClient`: byte-exact download; 404 → error containing
status; `download_to_file` writes tempdir file, creates missing parent
dirs, error leaves **no** partial file (current write-after-download
behavior, locked in by test), overwrite replaces content.
Plus one loopback test: hand-rolled HTTP/1.1 server on tokio
`TcpListener` bound to `127.0.0.1:0` serving a canned response,
exercising the real `ReqwestHttpClient::download_to_file` end-to-end —
no new dependencies (no wiremock), loopback only.

Temp dirs: hand-rolled helper (`std::env::temp_dir()` + pid/counter
unique subdir, removed on drop) — no `tempfile` dep (decision D4).

---

## 5. Implementation sequencing (after approval)

1. Logging: add `tracing-subscriber`, init in `ruvio-app`, capture-layer
   test util. (No behavior change; nothing logs yet.)
2. Clock trait + `SystemClock`/`ManualClock`; migrate sites crate-by-crate.
3. HTTP trait + `ReqwestHttpClient` + `MockHttpClient`; migrate
   subtitles (`load_addon_subtitles`, downloader) and land §4 tests;
   then addons and remaining builder sites.
4. Storage: trait extensions; move secure impls into `ruvio-storage`.
5. SQLite sub-plan (§3.5 order).
6. Settings: typed player-settings module over KV (port from Kotlin
   keys); config single-injection cleanup.

Acceptance at each step: existing 162 tests green + new offline tests;
no network beyond loopback in tests; Kotlin tree untouched.

## 6. Non-goals

UniFFI/JNI bridging (plan: UI phase), any UI/shell code, Android
Keystore / iOS Keychain impls, typed SQL tables beyond `kv` v1, iOS
UserDefaults migration source, HTTP/2 or connection-pool tuning.

## 7. Decisions needed at approval

- **D1** Storage engine: rusqlite `bundled` (recommended) vs sqlx vs other.
- **D2** `HttpClient`: per-call `RequestOptions` (timeout/max_bytes at
  call sites, recommended) vs client-level config only.
- **D3** Add `tracing-subscriber` workspace dep (recommended) or defer logging.
- **D4** Offline tests: hand-rolled tempdir + loopback server (recommended,
  zero new deps) vs adding `tempfile`/`wiremock` dev-deps.
- **D5** Settings: no new trait, typed modules over `KeyValueStore`
  (recommended) vs a dedicated `SettingsStore` trait.
- **D6** `FileSecureStore` plaintext JSON acceptable until the keyring
  impl lands (tests/desktop only), or block secret use until then?
- **D7** SQLite backend default flip: after migration tests + one clean
  CI cycle (recommended), or keep `json` default through Phase 2.

---

## Amendments after approval (2026-12-31)

Decisions: **D1** rusqlite `bundled` accepted. **D2** per-call
`RequestOptions` accepted. **D3** `tracing-subscriber` accepted.
**D4** hand-rolled mock/tempdir/loopback accepted (zero new dev-deps).
**D5** no Settings trait accepted. **D6: `FileSecureStore` is
development-only** — secure OS storage (keyring/Keystore/Keychain) is a
release gate; release builds must not persist secrets through the file
fallback (enforced at composition-root selection when that module is
implemented). **D7: JSON stays the default backend**; SQLite remains
behind the `storage_backend` flag until the gates below pass.

### Migration gates (blocking requirements)

- **G1 — sync-block:** a failed or incomplete migration must block sync
  pushes. Design: migration writes `meta.migration_state`
  (`complete` | `incomplete:<stores>` | `failed:<error>`) in the
  destination store; every sync-push entry point (`ruvio-sync`) checks
  the gate before pushing and refuses (typed error, no network calls)
  unless state is `complete`. Must be covered by a test with an
  incomplete-migration fixture.
- **G2 — secrets never enter kv:** the importer classifies keys;
  token/credential/password/PIN-classified values go to `SecureStore`
  only. Test: after migrating a fixture legacy dir, the `kv` table
  contains no secret-classified keys and the secure store holds them.
- **G3 — completeness rule:** migration may be marked `complete` only
  when every Kotlin store that holds user data is mapped. Unmapped
  stores are listed below; a store may be declared droppable only
  explicitly, per store, with justification recorded at importer
  implementation (caches/ephemeral state are candidates, not defaults).
- **JSON → SQLite order (D7):** the same importer entry accepts the
  Rust `JsonFileStore` shape (`ruvio-kv.json`, already-prefixed flat
  map) as a source. Both migrations (Kotlin prefs→SQLite,
  JSON store→SQLite) are designed and tested while `json` remains the
  default; no default switch is proposed in Phase 2.

- **Importer execution model (deviation from §3.3, justified):** the
  importer writes directly into the destination trait object
  (resumable, overwrite-if-different) instead of §3.3's
  temp-DB-then-rename sketch. Reasons: destinations are trait objects
  including the live JSON backend (D7) where rename semantics do not
  exist; G1 already guarantees partial state never syncs; resumability
  avoids re-reading the whole legacy corpus after an interruption.
  Changed source values win on rerun; identical values skip. Tests:
  interrupted-then-changed-source rerun, corrupt-source, idempotent
  rerun, legacy files byte-identical throughout. Shells that want
  atomic file cutover can still stage a `SqliteStore` file themselves
  and point the importer at it.
- **Value-level secrets (G2 extended):** key classification alone leaked
  secrets nested inside JSON values and embedded in URLs (userinfo /
  secret query params). The importer now deep-scans values: JSON is
  walked recursively (secret-classified fields extracted to
  `SecureStore` under `<key>#<path>`, dropped from the kv copy) and
  string leaves URL-redacted, before the kv write. Gate: with no
  migration marker, sync also blocks when legacy data exists but was
  never imported (`legacy_data_present` over the source dir).
- **Lossless extraction + reconciliation (hardening round 2):** kv
  copies carry markers (`__ruvio_secret__:<derived>` /
  `{"__ruvio_secret_ref__": "<derived>"}`) instead of dropped fields;
  `RehydratingStore` stitches originals back on read through the
  normal `KeyValueStore` API (JSON-value-identical; URL/string leaves
  byte-exact — addon URLs used/synced are exactly the originals) and
  extracts on `put`, keeping secrets out of kv for runtime writes too.
  A persisted manifest (per-store keys → salted hashes, salt in
  SecureStore) drives rerun reconciliation: source-deleted/renamed
  keys are removed only while still migration-owned (hash match);
  Ruvio-edited ("dirty") and Ruvio-created entries are never
  overwritten or deleted by a rerun. Manifest is written plan-first so
  mid-write crashes still reconcile. Legacy detection ignores Ruvio's
  own files (`ruvio-kv.json`, `ruvio-secure.json`) so fresh installs
  are not mistaken for legacy; iOS UserDefaults cannot be detected
  from core (no files to scan) — iOS sync is blocked until migration
  state is `complete` (`assert_sync_allowed_for_platform` + forced
  legacy flag in the `ruvio-sync` gate), pending an FFI bridge.

### Kotlin constants check (cap + timeouts, cited)

| Constant | Kotlin source | Value | Rust alignment |
|---|---|---|---|
| Raw-body cap default | `features/addons/AddonPlatform.kt:23` (def), `:46` (default param of `httpRequestRaw`) | 1 MiB | `RequestOptions` default `max_bytes` for raw calls |
| Cap enforcement (Android raw path) | `androidMain/.../AddonPlatform.android.kt:328` (`readAtMostBytes`) | — | `read_bounded` semantics kept |
| Text path used by subtitle loader | Android: `executeTextRequest` (`AddonPlatform.android.kt:204`) reads via `readResponseBody` (:201-202) capped at `API_RESPONSE_MAX_BYTES` = 16 MiB (`core/network/ApiHttpClient.kt:10`), truncation appending `\n...[truncated]`; iOS `httpGetText` uncapped `bodyAsText()` (`AddonPlatform.ios.kt:99-113`) | 16 MiB (`TEXT_MAX_BYTES` in ruvio-net; over-cap → loader-empty, same net effect as Kotlin truncation→parse failure). Subtitle *file* cache streams uncapped to disk (`SubtitleFileCache.android.kt:88-97`) → `download_to_file` uncapped; in-memory `download()` uses the same proposed 16 MiB cap |
| Transport timeouts (Android) | `AddonPlatform.android.kt:117-119` | 60s connect/read/write | `RequestOptions` default timeout 60s |
| Transport timeouts (iOS) | `iosMain/.../AddonPlatform.ios.kt:86-88` | 60s request/connect | same |
| Loader caller timeout | `features/player/AddonSubtitleLoader.kt:118` | 10s (`withTimeoutOrNull(10_000L)`) | loader passes 10s |
| Subtitle download timeout | no Kotlin `SubtitlesDownloader` timeout found (downloads ride the text/raw paths above) | transport 60s | downloader uses 60s (was 30s in Rust; aligned) |

### Kotlin store inventory (51 stores: 51 expect = 51 Android actuals)

Heuristic mapping to Rust key prefixes / SecureStore; key-level mapping
is importer-module work. **17 stores remain UNMAPPED** and block
migration completeness under G3 until mapped or explicitly declared
droppable.

| `AddonStorage` | `nuvio_addons` | no | kv:addons_* | mapped |
| `AuthStorage` | `nuvio_auth` | yes | SecureStore | mapped |
| `AvatarStorage` | `nuvio_avatar_cache` | yes | UNMAPPED | **UNMAPPED** |
| `BingeGroupCacheStorage` | `nuvio_binge_group_cache` | yes | UNMAPPED | **UNMAPPED** |
| `CalendarStorage` | `nuvio_calendar` | yes | kv:calendar_* | mapped |
| `CardDepthStyleStorage` | `nuvio_card_depth_style` | yes | UNMAPPED | **UNMAPPED** |
| `CollectionMobileSettingsStorage` | `nuvio_collection_mobile_settings` | yes | kv:collections_* | mapped |
| `CollectionStorage` | `nuvio_collections` | yes | kv:collections_* | mapped |
| `ContinueWatchingEnrichmentStorage` | `nuvio_cw_enrichment` | yes | UNMAPPED | **UNMAPPED** |
| `ContinueWatchingPreferencesStorage` | `nuvio_continue_watching_preferences` | yes | UNMAPPED | **UNMAPPED** |
| `CustomPosterUrlStorage` | `nuvio_custom_poster_url` | yes | UNMAPPED | **UNMAPPED** |
| `DebridSettingsStorage` | `nuvio_debrid_settings` | yes | kv:settings_* | mapped |
| `DiscoverSelectionStorage` | `nuvio_discover_selection` | yes | UNMAPPED | **UNMAPPED** |
| `DownloadSubtitleStorage` | `—` | yes | kv:downloads_* | mapped |
| `DownloadsStorage` | `nuvio_downloads` | yes | kv:downloads_* | mapped |
| `EpisodeReleaseNotificationsStorage` | `nuvio_episode_release_notifications` | yes | UNMAPPED | **UNMAPPED** |
| `EpisodeShuffleStorage` | `episode_shuffle` | yes | UNMAPPED | **UNMAPPED** |
| `HomeCatalogSettingsStorage` | `nuvio_home_catalog_settings` | yes | kv:settings_* | mapped |
| `LibraryDisplaySettingsStorage` | `nuvio_library_display_settings` | yes | kv:library_* | mapped |
| `LibraryStorage` | `nuvio_library` | yes | kv:library_* | mapped |
| `MdbListSettingsStorage` | `nuvio_mdblist_settings` | yes | kv:settings_* | mapped |
| `MemberAssetStorage` | `nuvio_member_access` | yes | UNMAPPED | **UNMAPPED** |
| `MetaScreenSettingsStorage` | `nuvio_meta_screen_settings` | yes | kv:settings_* | mapped |
| `P2pSettingsStorage` | `torrent_settings` | yes | kv:settings_* | mapped |
| `PlatformMdbListSyncStorage` | `nuvio_mdblist_sync` | no | kv:mdblist_* | mapped |
| `PlayerSettingsStorage` | `nuvio_player_settings` | yes | kv:settings_* | mapped |
| `PlayerTrackPreferenceStorage` | `nuvio_player_track_preferences` | yes | kv:settings_* (player settings domain) | mapped |
| `PosterCardStyleStorage` | `nuvio_poster_card_style` | yes | UNMAPPED | **UNMAPPED** |
| `ProfilePinCacheStorage` | `nuvio_profile_pin_cache` | yes | SecureStore (PIN material — never kv) | mapped (secure) |
| `ProfileStorage` | `nuvio_profile_cache` | yes | kv:profiles_* | mapped |
| `ResumePromptStorage` | `nuvio_resume_prompt` | yes | UNMAPPED | **UNMAPPED** |
| `SearchHistoryStorage` | `nuvio_search_history` | yes | UNMAPPED | **UNMAPPED** |
| `SeasonViewModeStorage` | `nuvio_season_view_mode` | yes | UNMAPPED | **UNMAPPED** |
| `SentrySettingsStorage` | `nuvio_sentry_settings` | yes | kv:settings_* | mapped |
| `ServerConfigurationStorage` | `server_configuration` | yes | kv:servers_* (persisted custom servers) | mapped |
| `ServerStorage` | `nuvio_servers` | yes | kv:servers_* | mapped |
| `SimklAuthStorage` | `—` | no | kv:simkl_* | mapped |
| `SimklSyncStorage` | `—` | yes | kv:simkl_* | mapped |
| `StreamBadgeSettingsStorage` | `nuvio_stream_badge_settings` | yes | kv:settings_* | mapped |
| `StreamLinkCacheStorage` | `nuvio_stream_link_cache` | yes | UNMAPPED | **UNMAPPED** |
| `SubtitleFontStorage` | `—` | no | UNMAPPED | **UNMAPPED** |
| `SyncClientIdentityStorage` | `nuvio_sync_client_identity` | yes | UNMAPPED | **UNMAPPED** |
| `ThemeSettingsStorage` | `nuvio_theme_settings` | yes | kv:settings_* | mapped |
| `TmdbSettingsStorage` | `nuvio_tmdb_settings` | yes | kv:settings_* | mapped |
| `TraktAuthStorage` | `nuvio_trakt_auth` | yes | kv:trakt_* | mapped |
| `TraktCommentsStorage` | `nuvio_trakt_comments` | yes | kv:trakt_* | mapped |
| `TraktLibraryStorage` | `nuvio_trakt_library` | yes | kv:library_* | mapped |
| `TraktSettingsStorage` | `nuvio_trakt_settings` | yes | kv:settings_* | mapped |
| `TraktSyncStorage` | `—` | yes | kv:trakt_* | mapped |
| `WatchProgressStorage` | `nuvio_watch_progress` | yes | kv:watch_progress_* | mapped |
| `WatchedStorage` | `nuvio_watched` | yes | kv:watched_* | mapped |

