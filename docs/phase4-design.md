# Phase 4 design — TMDB and addons manager

**Status: design only. No code in this step.** Implementation
starts only after approval. Follows `docs/Ruvio_build_plan_v3.md`
phase order step 4 ("TMDB and the addons manager") and the
Phase 2/3 seams: all time logic reads `ruvio_config::Clock`,
persistence goes through `ruvio_storage::KeyValueStore`, secrets
through `ruvio_storage::SecureStore`, HTTP through the
`ruvio_net::HttpClient` trait (Phase 2 §1.1), no UI.

Release blockers **RB-1** (secure OS secret storage) and **RB-2**
(SharedPreferences extraction) in `docs/release-blockers.md`
are unchanged and are *not* solved by this phase; in
particular real TMDB user keys must not be persisted through
the development-only `FileSecureStore` in release builds until
RB-1 lands (composition-root guard, §3.1).

Recorded at Phase 3 close (2027-01-01): `nuvio_member_access`
declared droppable (`DROPPABLE_STORES`, `migration.rs`, with
Kotlin-write justification; `UNMAPPED_STORES` 15 → 14), and
shuffle resume assigned to the backlog as **BL-1, proposed
phase 4.5** (`docs/backlog.md`). Neither is Phase 4 work.

## 1. Scope

In scope (local behaviour of the Kotlin features, ported
exactly):

- **TMDB settings**: typed settings repository (enabled,
  language, 11 `use*` flags), user API key in `SecureStore`
  with bundled-key fallback, settings sync export/replace
  (key never synced).
- **TMDB ID resolution** (`TmdbService`): IMDb↔TMDB lookup with
  caches, media-type normalization, URL building.
- **TMDB metadata** (`TmdbMetadataService`): enrichment fetch
  + pure mapping (`applyEnrichment`, `buildStandaloneMeta`,
  episode enrichment, person detail, entity browse, localized
  backdrop, recommendations, collections, trailers), image
  language selection, age-rating regions.
- **Addons manager (local core)**: installed-addons storage
  codec, manifest fetch lifecycle (refresh jobs), install
  (URL normalization, tracking-addon consent gate),
  remove/move/enable edits, pending-edit queue.
- **Addon sync (full-replace)**: pull → apply pending edits →
  persist → push whole list → acknowledge, with the Phase 2
  migration gate and the Phase 3 unreadable-payload rule.
- **Addons HttpClient migration** (Phase 3 deferral): the
  addons and TMDB clients stop using ad-hoc `reqwest` and run
  over the `ruvio_net::HttpClient` trait.
- **CW enrichment cache + metadata projection** (Phase 3 Q4
  deferral): `ContinueWatchingEnrichmentCache` (+ importer
  mapping for `nuvio_cw_enrichment`) and
  `WatchProgressMetadataProjection` pure functions/overlay.

Out of scope (named now so nothing is silently half-ported):

- **UI**: `AddonsScreen`, `TrackingAddonConsentDialog`,
  `TmdbSettingsPage`, `TmdbEntityBrowseScreen`,
  `AddonListRows` Compose glue, `EpisodeShuffleSheet` (BL-1).
  Pure list-row *data* (`buildAddonListRows`) is in scope;
  composables are not.
- **Caller wiring**: `MetaDetailsRepository` (enrich after
  addon meta, standalone when no addon meta) belongs to the
  details phase. Phase 4 provides the enrich/standalone API;
  `TmdbSettingsRepository.invalidateMetadata` therefore calls
  a callback seam instead of the Kotlin singletons.
- **Collections resolver** (`TmdbCollectionSourceResolver`,
  720 lines in `features/collection`): inventoried in §2.5,
  proposed deferral — see Q6.
- **Addon events dispatcher** (`AddonEventDispatcher`):
  inventoried in §2.1, proposed partial — see Q5.
- **Tracking providers** (Trakt/SimKL/MDBList metadata
  enricher siblings, provider progress sources): their own
  phases. The CW enrichment cache is ported for all
  `WatchProgressSource` scopes, but only the Nuvio source is
  populated in this phase (Phase 3 Q3 stance).
- **Sync wiring beyond addons**: library/progress/watched
  full sync remains the later sync phase. Phase 4 fixes the
  *shape* of the existing `ruvio-sync` addon pull/push (§2.1)
  because full-replace push of the wrong shape is a data
  risk, and implements the manager-side pending-edit flow
  Kotlin tests as local behaviour.

## 2. Kotlin source inventory vs. what exists in Ruvio

Status key: **Ported** (matches Kotlin) · **Partial/
divergent** (exists but behaviour differs — divergence named)
· **Missing** · **Excluded** (UI/platform, replaced by a
Phase 2 seam). "Rust today" was audited at Phase 4 design
time (HEAD after Phase 3 close).

### 2.1 `features/addons` (commonMain)

| Kotlin file | Functions / types | Rust today |
|---|---|---|
| `AddonModels.kt` | `AddonManifest`, `AddonResource`, `supportsResource`, `ADDON_PLAYER_RESOURCE`/`ADDON_LIBRARY_RESOURCE`, `isTrackingAddon`, `AddonCatalog`, `AddonExtraProperty`, `AddonBehaviorHints`, `ManagedAddon` (`isActive`, `displayTitle`), `AddonsUiState`, `AddonOverview`, `toOverview()`, `enabledAddons()`, `hasPendingEnabledManifests()`, `isWaitingForFirstEnabledManifest()`, `firstEnabledManifestError()`, `AddAddonResult` | **Partial.** All types in `ruvio-models/src/addon.rs`; `supports_resource`, `is_tracking_addon`, `addons_overview` ported. `displayTitle` fallback is a hard-coded `"Add-on"` (Kotlin: localized `generic_addon`). The last four list helpers and `AddonsUiState` are **missing**. |
| `AddonManifestParser.kt` | `parse`, `resources`, `catalogs`, `behaviorHints`, `requiredString` (localized error), `optionalString`, `stringList`, `array`, `boolean`, `primitiveContent` (string-or-number `default`; bool/null → null), `int`, `resolveAgainstManifest` | **Ported** (`ruvio-addons/src/manifest.rs`, Phase 1 probe-compared; KI-1 root-relative logo behaviour kept deliberately, `docs/rust-port-gaps.md`). Catalog edge cases (`extraRequired` malformed entries, non-object `behaviorHints`) to be re-verified by parity in step 6. |
| `AddonTransportUrls.kt` | `addonTransportBaseUrl`, `buildAddonResourceUrl`, `encodeAddonPathSegment` (unreserved bytes kept, else `%XX` uppercase) | **Ported** (`manifest.rs`; `catalog-url-*` parity fixtures green). |
| `AddonCatalogRequirements.kt` | `requiredExtraNames`, `requiresExtra`, `isSearchOnlyCatalog`, `requiredGenreDefault`, `canBeRequestedWith` | **Missing.** Fields exist on the model; no helper anywhere in the workspace. |
| `AddonHttpClient.kt` | `fetchAddonResponseText(url, forceRefresh)` — `forceRefresh` adds `Cache-Control: no-cache` | **Partial.** `AddonHttpClient::get_json` is unconditional GET, no headers, 30 s timeout, errors embed the URL. Target of the HttpClient migration (§3.5). |
| `AddonPlatform.kt` | `expect AddonStorage` (installed URLs / enabled states / pending edits, per profile), `RawHttpResponse`, `DefaultRawHttpResponseMaxBytes` (1 MiB), `expect httpGetText/httpPostJson/httpGetTextWithHeaders/httpPostJsonWithHeaders/httpRequestRaw` | **Partial.** Storage seams exist (`KeyValueStore`/`SecureStore`); `ruvio-net` has `HttpClient` trait + `ReqwestHttpClient` + `MockHttpClient` + `RequestOptions`, but **no** text-with-headers/raw equivalents and neither addons nor TMDB use the trait yet. |
| `AddonRepository.kt` | Manager object: `initialize`/`loadLocalAddons`, `onProfileChanged`, `clearLocalState`/`reset`/`selectSync`/`isCurrent`, `pullFromServer`, `syncAddons(pendingOnly)`, `applyRows`, `awaitManifestsLoaded`, tracking-consent flow (`requestTrackingConsent`/`dismissTrackingConsent`/`installWithTrackingConsent`), `addAddon`, `installManifest`, `removeAddon`, `moveAddon`, `setAddonEnabled`, `canEdit`, `refreshAll`, `refreshAddon`, `edited`, `retryPendingEdits`, `schedulePush` (500 ms debounce), `markRefreshing`, `persist`, `resolveEffectiveProfileId`/`isUsingPrimaryAddonsFromSecondaryProfile`; `AddonRefreshJobs` (`start`/`isCurrent`/`cancelAll`); `dedupeManifestUrls`, `ensureManifestSuffix`, `normalizeManifestUrl` | **Missing.** `ruvio-addons` today is a stateless fetch+parse client (`fetch_manifest/catalog/meta/streams/subtitles/resource`); no manager, no refresh jobs, no consent state, no URL normalization helpers. |
| `AddonSync.kt` | `AddonRow{url,name,enabled,sort_order}` (+ `@Transient manifestUrl = ensureManifestSuffix(url))`, `AddonEdit` (`Install`/`Remove`/`SetEnabled`/`Move`), `applyEdits`, `AddonAccount{userId,server}`, `shouldPushAddonsToServer`, `currentAddonAccount`, `AddonSync` (`loadPending`/`enqueue`/`acknowledge`/`save`), `pull` (exact-count completeness check), `push` (sort reindex, `p_profile_id`/`p_addons`/origin params, account+profile revalidation, full-replace RPC `sync_push_addons`) | **Partial/divergent — highest risk.** `ruvio-sync::pull_addons` decodes to `ManagedAddon` (no exact-count check); `push_addons` sends serialized `ManagedAddon` JSON (wrong shape), no sort reindex, no account/profile revalidation. It does pass the migration gate (`gate()`) and origin wrapping. `AddonRow`/`AddonEdit`/`applyEdits`/pending edits exist **nowhere**. |
| `AddonEvents.kt` | `AddonPlayerAction`, `AddonLibraryAction`, `AddonPlayerEventTarget`, `AddonEventDispatcher` (`hasEnabledAddonFor`, `player`, `library`, `libraryVideos` — 100-id chunks, blank/`ServerItemRef` guards, per-addon queues, 10 s timeout, failures swallowed), `libraryVideoIdChunks`, `buildAddonEventUrl` | **Missing** (Phase 3 deferral). See Q5. |
| `AddonListRows.kt` | `buildAddonListRows` (pure; optional built-in Usenet row at `BuiltInUsenetOrder` index), `rememberAddonListRows`/`moveAddonListRow*` (Compose + `UsenetRepository`) | **Missing.** Pure part portable; Compose excluded (Q10). |
| `AddonsScreen.kt`, `TrackingAddonConsentDialog.kt` | UI | **Excluded.** |

Platform actuals (`AddonStorage` + HTTP):

| Kotlin file | Behaviour | Rust today |
|---|---|---|
| `AddonPlatform.android.kt` | SharedPrefs `nuvio_addons`: URLs newline-joined (`installed_manifest_urls_<pid>`, trimmed, blanks dropped), enabled states `"url\tenabled"` lines (anything ≠ `"false"` → true), pending-edits JSON string. OkHttp: 50 MB disk cache (`cacheDir/addon_http`), `IPv4FirstDns`, 60 s timeouts, redirects, `appUserAgent`, Sentry breadcrumb + network-error interceptors. Text reads capped at `API_RESPONSE_MAX_BYTES` (16 MiB) with `"\n...[truncated]"` marker; non-2xx → `network_request_failed_http <status>`; blank → empty-body error. `httpRequestRaw`: byte cap (`readAtMostBytes`), charset decode w/ UTF-8 fallback, headers lower-cased + `","`-joined. | **Partial.** Phase 2 `ruvio-net` constants cite these lines (`DEFAULT_TIMEOUT` 60 s, `TEXT_MAX_BYTES` 16 MiB, `DEFAULT_MAX_BYTES` 1 MiB) but truncation surfaces as `TooLarge` error (documented divergence, Q4); no disk cache/DNS/interceptor equivalents (reqwest defaults). Storage formats are what the Phase 2 importer already ingests (`addons_` prefix, §3.2). |
| `AddonPlatform.ios.kt` | UserDefaults, same keys/formats; Ktor/Darwin 60 s, `appUserAgent` header; text **uncapped** (`bodyAsText()`) | **Divergent by Phase 2 decision:** Rust follows the Android ceiling on all platforms. Kept (Q4). |
| `desktopMain` | No addons/TMDB actuals in Kotlin | Rust reqwest path is desktop-capable as-is. |

### 2.2 `features/tmdb` (commonMain)

| Kotlin file | Functions / types | Rust today |
|---|---|---|
| `TmdbSettings.kt` | `TmdbSettings` — 14 fields (`enabled=false`, `apiKey=""`, `language="en"`, 11 `use*` flags default `true`) | **Missing.** Only the bundled key exists (`ruvio-config::RuntimeConfigs::tmdb_api_key`). |
| `TmdbSettingsStorage.kt` | `expect` object: load/save × 14 fields, `exportToSyncPayload`, `replaceFromSyncPayload` (sync keys = all fields **except** `apiKey`) | **Missing** typed layer. Importer mapping `nuvio_tmdb_settings → Kv("settings_")` exists (Phase 2); `tmdb_api_key*` keys are secret-classified and land in `SecureStore` on import (§3.1). |
| `TmdbSettingsRepository.kt` | `snapshot`, `ensureLoaded`, `onProfileChanged`, `effectiveApiKey` (user key, else bundled `TmdbConfig.API_KEY`), `setEnabled`, `setApiKey` (trim; change invalidates metadata), `setLanguage` (`normalizeLanguage`), 11 × `setUse*` via `setBoolean`, `loadFromDisk` (defaults; key-change on reload invalidates), `publish`, `invalidateMetadata` (`MetaDetailsRepository.clear` + `ContinueWatchingEnrichmentCache.clearAll`), `normalizeLanguage` (trim, `_`→`-`, blank→`""`) | **Missing.** `ruvio-app` wires `TMDB_API_KEY` env → `TmdbClient` directly (no per-profile key, no settings). |
| `TmdbService.kt` | `ensureTmdbId` (strip `tmdb:`/`movie:`/`series:`, cut at `:`/`/`, trim; blank→null; all-digits→itself; `tt…`→`imdbToTmdb`; else `tt…` fallback→`imdbToTmdb`), `tmdbToImdb` (both-direction caches, `"<kind>/<id>/external_ids"`, populate reverse cache), `imdbToTmdb` (`find/<id>?external_source=imdb_id`; movie/tv picks first result `>0`; other types movie→tv), `normalizeMediaType` (movie/film→movie; tv/series/show/tvshow→tv; else trimmed-lower), `buildTmdbUrl` (`api_key` first, blank query values skipped, **no percent-encoding**), `fetch` (runCatching → null; logs endpoint + error message only) | **Partial/divergent** (`ruvio-metadata`): `normalize_media_type` ported. `build_tmdb_url` **percent-encodes** (Kotlin joins raw — observable divergence, Q3). `ensure_tmdb_id` returns `"tmdb:{id}"` (Kotlin: bare digits — Q11), only strips `tmdb:`, no digit/prefix path. `imdb_to_tmdb` loses the unknown-type tv fallback. **No caches.** |
| `TmdbMetadataService.kt` (2265 lines) | `cachedOriginalTitle`; `fetchLocalizedBackdrop` (semaphore 4, 256-cap cache, `w1280`); `fetchPersonDetail` (+ English-fallback triggers, 4 credit buckets, `selectPreferredCredits`, `shouldPreferCrewCredits`); `fetchEntityBrowse`, `fetchEntityRailPage` (discover movie/tv, CJK→English titles), `fetchEntityHeader` (company/network), `mapEntityDiscoverResult`, `buildEntityMediaOrder`, `normalizeEntitySourceType`; `enrichMeta`, `fetchStandaloneMeta`, `buildStandaloneMeta` (pure), `applyEnrichment` (pure; per-`use*` flags; trailer merge; **never** replaces episode/top-level release dates); `fetchEnrichment` (concurrent details + `aggregate_credits` tv / `credits` movie + images + age ratings; conditional recommendations/trailers; English fallback names; collection when `belongs_to_collection`); `fetchEnglishFallbackNames`, `fetchEpisodeEnrichment` (per-season, still/season-poster `w500`), `fetch` (blank key→null; logs endpoint only), `fetchMoreLikeThis`, `fetchCollection` (parts sorted `releaseDate ?: "9999"`), `fetchTrailers`, `fetchTmdbVideos`; pure helpers `normalizeTmdbLanguage` (`en` default, `es-419→es-MX`), `normalizeMetaType`, `containsCjkOrHangul`, `resolvePersonName`, `isTalkShowGuestAppearance` (genre 10767 + host regex), `discoverResultsContainCjkTitles`, `englishDiscoverTitlesById`, `personCreditsContainCjkTitles`, `englishCreditTitlesById`, `buildImageUrl`; models `TmdbEnrichment` (+`hasContent`), `TmdbEpisodeEnrichment`, ~25 response DTOs, `TmdbEntityKind`/`TmdbEntityMediaType`, entity header/rail/browse data | **Missing** except a divergent skeleton: `TmdbClient::fetch_details` uses `append_to_response` (Kotlin never does), `age_rating` scans US only (Kotlin: `preferredAgeRatingRegions`), `enrich_details` is a single append-call mapping (poster `w500` only-if-none, backdrop `w780`, rating certified `vote_count ≥ 100`) that matches **no** Kotlin path. No `TmdbEnrichment`, no pure apply/standalone, no person/entity/episode/trailer/collection/recommendation fetchers, no caches. `MetaDetails`/`MetaPreview`/`MetaPerson` types exist (`ruvio-models`, Phase 1 parsers). |
| `TmdbImages.kt` | `tmdbImageLanguages` (lang, lang-REGION, `en`, `null` — distinct), `selectBestLocalizedImagePath` (exact lang+region > lang+null-region > lang > `en` > null; region defaults pt→PT, es→ES), `TmdbImagesResponse`, `TmdbImage` | **Missing.** Only `tmdb_image_url`/`poster_url`/`backdrop_url` path joiners exist. |
| `TmdbAgeRatings.kt` | `preferredAgeRatingRegions` (explicit `xx-YY` region, else 37-entry language→region table; distinct + `US` + `GB`) | **Missing** (US-only scan noted above). |
| `TmdbSettingsStorage.android.kt` / `.ios.kt` | Prefs file `nuvio_tmdb_settings` (Android) / UserDefaults (iOS); keys via `ProfileScopedKey.of(key)` = `"<key>_<activeProfileId>"`; sync payload via `encodeSyncBoolean/String`; `replaceFromSyncPayload` removes sync keys then applies present ones (**never touches `apiKey`**) | Importer-side coverage exists (§2.1 storage row). On-device actuals are replaced by `KeyValueStore`/`SecureStore` (§3.1). |
| generated `TmdbConfig.kt` (`composeApp/build.gradle.kts:91-102,331`) | `API_KEY` baked at build time from `local.properties` `TMDB_API_KEY` | **Exists in Rust form:** `RuntimeConfigs::tmdb_api_key` (`RUVIO_TMDB_API_KEY` env), consumed by `ruvio-app`. Effective-key selection logic missing (Q1). |
| `TmdbSettingsPage.kt` | UI | **Excluded.** |

### 2.3 Adjacent TMDB consumers (boundary)

| Kotlin file | Functions | Rust today / Phase 4 stance |
|---|---|---|
| `features/details/MetaDetailsRepository.kt` (`:291`, `:367`) | Calls `TmdbMetadataService.enrichMeta` after addon meta; `fetchStandaloneMeta` when no addon meta | Caller not ported. Phase 4 ships the API + a metadata-invalidation callback seam; wiring is details-phase work (§1). |
| `features/collection/TmdbCollectionSourceResolver.kt` (720 lines) | `resolve`, `importMetadata`, `searchCompanies/searchCollections/searchKeywords`, `genres`, `parseTmdbId`, `presets`, `resolveList/resolveCollection/resolvePersonCredits/resolveDiscover`, `sortedFor`, `toPreview` ×4, `movieSort`/`tvSort` | **Missing.** Inventoried here; proposed deferral to the collections phase (Q6). Its TMDB list/discover DTOs overlap `TmdbMetadataService`'s but the feature (sources, presets, paging) is collections-owned. |

### 2.4 Deferred Phase 3 items now in scope

| Kotlin file | Functions / types | Rust today |
|---|---|---|
| `features/watchprogress/ContinueWatchingEnrichmentCache.kt` | `CachedNextUpItem`, `CachedInProgressItem` (+`resolvedProgressKey`), `CachedEnrichmentPayload`; cache object: `getNextUpSnapshot`/`getInProgressSnapshot`/`getSnapshots`, `saveSnapshots` (generation guard, equal-payload skip unless `force`, legacy-key removal, `savedVersion` bump), `invalidate`, `clearAll` (all sources), `clearLocalState`, `onProfileChanged`, `loadPayload` (null-caching; malformed→key removed + empty), keys `cw_enrichment_cache_<source>_<pid>` + legacy `cw_enrichment_cache_<pid>` | **Missing.** Store `nuvio_cw_enrichment` unmapped (14). Android actual: prefs `nuvio_cw_enrichment`; iOS: UserDefaults. |
| `features/watchprogress/ContinueWatchingEnrichmentStorage.kt` | `expect` load/save/remove payload | Replaced by `KeyValueStore` (§3.7). |
| `features/watchprogress/WatchProgressMetadataProjection.kt` | `WatchProgressMetadataKey`, `metadataKey()` (parentMetaType ifBlank contentType), `enrichWatchProgressEntry` (videoId replaced only for non-local sources; blank-field fallbacks; episode overview > meta description), `needsRemoteMetadataEnrichment`, `ProviderProgressMetadataOverlay` (`clear`/`put` source-switch clears, returns changed/`project`) | **Missing.** Phase 3 progress repository explicitly defers overlay (`watch_progress_repository.rs:11`). Types needed (`WatchProgressEntry`, `MetaDetails`, `WatchProgressSource`) already exist in `ruvio-models`. |

## 3. Design rules and seams

### 3.1 TMDB keys — SecureStore only, never logged/fixtured/errored

- The user API key lives **only** in `SecureStore` under
  `tmdb_api_key_<profileId>` — the exact key the Phase 2
  importer already writes there for whole-key secrets
  (`is_secret_key("tmdb_api_key…")` is true; `build_plan`
  passes the original key through, `migration.rs` build_plan).
  Step 2 must verify this with an importer round-trip test
  before the repository reads it (Phase 3 Q1 pattern).
- Non-secret settings fields live in `KeyValueStore` under
  the importer-produced keys (`settings_tmdb_enabled_<pid>`,
  …), read/written as one settings document or per-field
  keys — per-field keys mirror Kotlin/actuals and keep the
  sync export trivial; choose per-field (Q2).
- `effective_api_key()` = SecureStore user key (trimmed,
  non-blank) else the injected bundled key
  (`RuntimeConfigs::tmdb_api_key`, Q1). The bundled key is
  build/env configuration, never persisted per-user.
- The key is never: logged (endpoints only, as Kotlin
  `fetch` does — and error strings must be scrubbed of URLs
  before logging), put in errors (`TmdbError` carries
  endpoint + status/kind, never the URL/query), written to
  fixtures (§5 redaction), or included in sync payloads
  (export/replace exclude it, exactly like Kotlin
  `syncKeys`). `Debug` impls for settings/client types must
  not print the key field.
- Release guard: persisting a user key through
  `FileSecureStore` is refused unless the composition root
  explicitly enables the dev store (RB-1).
- Divergence (BL-4, user-approved 2027-01-01): profile
  deletion and account wipe clear `tmdb_api_key_<pid>` from
  SecureStore. Kotlin clears it nowhere; Ruvio clears it at
  both points (documented in `docs/backlog.md` BL-4).

### 3.2 Addon URLs — byte-exact

- Stored form stays Kotlin's: one string value per profile —
  newline-joined manifest URLs, `"url\tenabled"` lines,
  pending-edits JSON — under keys the importer already
  produces (`addons_installed_manifest_urls_<pid>`, …).
- Importer secret extraction (Phase 2 G2) replaces
  secret-named URL query values/userinfo with markers in
  kv and stores the real values in `SecureStore`;
  `RehydratingStore` stitches them back on read. The
  manager must read installed URLs **through** that
  rehydrating view so URLs it uses, dedupes, compares and
  pushes are byte-exact originals (task requirement), while
  the raw kv copy never holds the secret. Push sends the
  rehydrated `AddonRow.url` verbatim.
- Transformations happen exactly where Kotlin does them and
  nowhere else: `normalizeManifestUrl` once at add-time
  (trim, `stremio://`→`https://`, bare host→`https://…`,
  strip fragment, append `/manifest.json`, keep query);
  `ensureManifestSuffix` on load-dedupe and enabled-map keys
  and for `AddonRow.manifestUrl`. Stored URLs are never
  re-trimmed/re-encoded (newline/tab separators already
  preclude those bytes; a URL containing either is rejected
  at add-time).
- URLs (which may carry credentials) are never logged:
  log lines carry profile id / counts / addon *id* only,
  mirroring Kotlin's push-failure line.

### 3.3 Unreadable-payload gate (addon sync is full-replace)

Phase 3 rule, applied to the addon manager (the dangerous
case: a full-replace push):

- If any local addon payload (installed URLs, enabled
  states, pending-edits JSON) fails to decode, the manager
  preserves the stored bytes untouched, reports
  `payload_unreadable`, refuses edits (install/remove/move/
  toggle) and **refuses to push**. Kotlin's tolerant
  line-parsing and silent pending-edit drop
  (`runCatching…getOrNull()` in `AddonSync.loadPending`) are
  deliberate divergences, recorded here.
- Pull must not overwrite an unreadable local payload:
  `pullFromServer` still fetches, but applying rows is
  refused while unreadable (surface the state; user can
  discard/reset the local list explicitly).
- TMDB settings: a corrupt settings document likewise
  blocks writes (never overwritten); reads fall back to
  defaults + bundled key, and the SecureStore user key is
  still honoured (it is separately stored).

### 3.4 Migration gate + full-replace sequence

- Every push path passes
  `ruvio_storage::assert_sync_allowed` before anything is
  sent (the existing `ruvio-sync::push_addons` `gate()`
  call is retained and moved behind the manager flow).
  Pull alone is ungated (Kotlin parity; pull cannot destroy
  local data while §3.3 holds).
- Sequence ports Kotlin `syncAddons` exactly: pull (with
  exact-count completeness check — mismatch aborts, pending
  kept) → `applyEdits(remote, pending)` → persist locally →
  if merged == remote, acknowledge pending without pushing →
  else push the **whole** merged list
  (`sync_push_addons` RPC, sort_order reindexed, origin
  client id) → acknowledge exactly the pushed count.
  Account/profile staleness (`isCurrent`) discards stale
  completions; edits made during upload stay pending for
  the next cycle (Kotlin `AddonSyncTest` scenarios are the
  mirror-test template, §5).
- Secondary profiles with `usesPrimaryAddons` read/write
  profile 1's list and may not edit locally (Kotlin
  `resolveEffectiveProfileId`/`canEdit`).

### 3.5 Addons HttpClient migration

- Extend `ruvio_net::HttpClient` with the Kotlin surface:
  `get_text_with_headers`, `post_json_text` (raw string
  body), and `request_raw` returning
  `RawHttpResponse{status, status_text, url, body, headers,
  body_bytes}` with the 1 MiB default cap. Existing methods
  and `MockHttpClient` routes extend in kind.
- `AddonHttpClient` (fetch-manifest/catalog/meta/streams/
  subtitles/resource) and the TMDB client are rebuilt on
  `Arc<dyn HttpClient>` + composition-root `RequestOptions`
  (60 s; `User-Agent: app_user_agent`; `Accept:
  application/json`; `Cache-Control: no-cache` for
  force-refresh/events). Direct `reqwest` leaves both
  crates; `ruvio-addons`/`ruvio-metadata` depend on
  `ruvio-net` only.
- Behaviour preserved: non-2xx → error carrying status
  only (never URL); blank body → error kind; oversized →
  Q4 rule. `fetchAddonResponseText(forceRefresh)` becomes a
  header flag at the manager/refresh call sites.

### 3.6 Caches and concurrency

- Port Kotlin cache *semantics* (hit returns, negative
  caching where Kotlin caches null — backdrop), fetch
  concurrency (`coroutineScope`/`async` → `tokio::join`/
  `futures::future::join_all` behind the trait), and the
  backdrop semaphore (4). Cache bounds are Q7.
- TMDB ID caches are per-client `Mutex` maps updated in
  both directions on lookup (Kotlin populates reverse
  entries too). Refresh-job dedupe (`AddonRefreshJobs`:
  second request for same URL shares/cancels) ports as a
  manager-internal map with generation tokens, tested
  against Kotlin's `AddonRefreshJobsTest` scenarios.
- The 500 ms push debounce runs on an injected scheduler
  seam so tests drive it deterministically (Q12).

### 3.7 CW enrichment cache + metadata projection

- Importer: map `nuvio_cw_enrichment` with `""` prefix
  (verbatim keys `cw_enrichment_cache_<source>_<pid>`);
  removes the store from `UNMAPPED_STORES` in that step
  (14 → 13). Legacy unscoped-source key
  (`cw_enrichment_cache_<pid>`) is deleted on load/save,
  per Kotlin.
- Cache object ports in `ruvio-library` next to the
  progress repository (it needs `WatchProgressSource` and
  entry types only): generation via `AtomicU64` (injected
  `Clock` not needed — Kotlin generation is a counter),
  equal-payload write skip, `savedVersion` counter.
  Malformed payload handling corners Q8 (proposed: mirror
  Kotlin delete-and-treat-empty; this cache is regenerable
  derived data, not user data, so §3.3 does not apply).
- Projection ports as pure functions + `ProviderProgress
  MetadataOverlay` in `ruvio-library`; `MetaDetails` values
  are supplied by the caller (details phase resolves them
  via TMDB/addon fetchers). `needsRemoteMetadataEnrichment`
  gates resolver fetches later.
- `TmdbSettingsRepository` key-change invalidation calls
  two injected callbacks (clear details cache, clear CW
  enrichment for the active profile); no Kotlin singletons.

**Done 2027-01-01 (step 8):** as §4 step 8 note. Cache
object lives in `ruvio-library` beside the progress
repository; storage errors on load yield empty without
decode-caching (Kotlin prefs reads cannot fail); the
details-cache callback reaches the client's caches through
an app-held slot (the settings repo lives
inside `TmdbClient`, so no singleton is introduced).

### 3.9 Pre-step audit (2027-01-01, before step 1)

**Addon push shape.** `ruvio-sync::push_addons` serialized
`ManagedAddon` instead of Kotlin `AddonRow{url, name, enabled,
sort_order}` (`AddonSync.kt:23-30`). Callability audit: the
method is `pub` on `SupabaseSyncClient`, but a full-workspace
grep found **zero callers** (not app/ffi/desktop/ui; the sync
engine holds a client but never calls the addon methods) — a
public-API footgun, not a live bug. It now returns the typed
`SyncError::PushDisabled("sync_push_addons")` after the
migration gate and before any RPC, with a test
(`push_addons_is_disabled_after_gate_before_any_network_call`).
Re-enable only with the `AddonRow` payload + parity test
(step 7).

**Every other push/delete RPC** was compared with its Kotlin
adapter. Verdict: all twelve are disabled the same way (typed
`PushDisabled`, after gate/readable asserts, before RPC) —
each either differs in payload shape or has no executed-Kotlin
parity test. Shapes are **not** fixed yet (sync phase).

| RPC | Kotlin payload (lines) | Rust today | Verdict |
|---|---|---|---|
| `sync_push_library_items` | `LibrarySyncItem` snake_case via `toSyncItem()` (`SupabaseLibrarySyncAdapter.kt:73-82,99-119,167-185`) | direct `LibraryItem` serde | differs → disabled |
| `sync_delete_library_items` | `p_keys` = `{content_id, content_type}` objects (`LibrarySyncAdapter.kt:8-11`; adapter `:86-97`) | `&[String]` | differs → disabled |
| `sync_push_watched_items` | `WatchedSyncItem{content_id, content_type, title, watched_at}` normalized (`SupabaseWatchedSyncAdapter.kt:91-110,133-141`) | `WatchedItem` serde | differs → disabled |
| `sync_delete_watched_items` | `p_keys` = `{content_id, season, episode}` objects (`:112-130`) | `&[String]` | differs → disabled |
| `sync_push_watch_progress` | `WatchProgressSyncEntry` snake_case + `resolvedProgressKey()` (`SupabaseProgressSyncAdapter.kt:83-114,131-142`) | `WatchProgressEntry` serde | differs → disabled |
| `sync_delete_watch_progress` | `p_keys` = `resolvedProgressKey()` strings (`:116-128`) | `&[String]` | shape ok only if caller resolves keys; no parity test → disabled |
| `sync_push_addons` | `AddonRow{url,name,enabled,sort_order}` (`AddonSync.kt:23-30,120-137`) | `ManagedAddon` serde | differs → disabled |
| `sync_push_collections` | `p_collections_json` = parsed `CollectionRepository.exportToJson()` (`CollectionSyncService.kt:109-123`) | arbitrary `Value` | params ok; no exporter/parity test → disabled |
| `sync_push_calendar_series` | chunked `CalendarSeries` encode, `encodeDefaults`, `explicitNulls=false` (`CalendarSync.kt:44-48,60-67`) | arbitrary `Value`, unchunked | differs → disabled |
| `sync_push_media_servers` | `SyncedServer` DTO list, `encodeDefaults` (`ServerSync.kt:13-28,113`; `MediaServerSync.kt:115-124`) | arbitrary `Value` | no encoder/parity test → disabled |
| `sync_push_provider_credentials` | `{provider, credential_json}` objects (`ProviderCredentialSync.kt:140-151`) | same objects | shape matches; no parity test → disabled |
| `sync_push_home_catalog_settings` | adds `p_platform` (`HomeCatalogSettingsSyncService.kt:154-160`) | missing `p_platform` | differs → disabled |

**Pulls + engine (pre-step 2 addendum).** The 15 pull/cursor
RPCs above are now disabled the same way (typed
`SyncError::SyncDisabled`, before any RPC), and
`SyncOrchestrator::sync_all` refuses with
`SyncDisabled("sync_all")` before any pull/merge/write —
pull row shapes and merge application have no executed-Kotlin
parity yet, so the whole pull+merge write path is off until
the sync phase. A test pins that local inputs stay unchanged.
Callability audit: **no app/FFI/desktop/UI path can run the
sync engine today** — no other crate depends on `ruvio-sync`
and nothing references `SyncOrchestrator`/`sync_all` outside
`ruvio-sync` and its tests. All 12 pushes, 15 pulls and the
engine entry are recorded as release blocker **RB-3**
(`docs/release-blockers.md`), assigned to the sync phase
(Phase 6).

**Q3 condition.** Kotlin TMDB callers prepare query values by
trimming only — e.g. `searchCompanies` passes
`mapOf("query" to trimmed)` (`TmdbCollectionSourceResolver.kt:118-126`)
into the raw-join `buildTmdbUrl` (`TmdbService.kt:121-138`), so
spaces/`&` in a search query reach the URL string raw (and break
it) in Kotlin too. Phase 4 tests pin exactly that behaviour
(trim at the caller-shaped boundary, raw join), and no URL
containing `api_key` may reach logs or errors: trait transport
errors are passed through `ruvio_net::redacted`, and TMDB
fetchers log endpoints only. Implemented/tested in step 1.

**Q11 condition.** Confirmed: nothing stored depends on the
current Rust `"tmdb:{id}"` return form. `ensure_tmdb_id`'s only
caller is `enrich_details` (`ruvio-metadata`), which strips the
prefix locally and stores nothing; other `"tmdb:"` occurrences
in the workspace are *content ids* from addon meta / Kotlin
convention (`"tmdb:$id"` previews), prefix parsers, or demo UI
data — none consume `ensure_tmdb_id`'s output. The contract fix
lands in step 3.

## 4. Proposed implementation steps (after approval)

Each step: CI-verified (check + test + arm64 + parity as
applicable), totals **read from CI output** (§6), push to
the phase branch only.

1. **HttpClient trait extension + migration** (§3.5): trait
   additions, `MockHttpClient` parity, rebuild
   `AddonHttpClient`/`TmdbClient` on the trait, URL-redaction
   helper. No behaviour change intended.
   **Done 2027-01-01** (`0d1d813` + fixes `4bee986`, `422f57d`):
   `post_json_text`/`get_text_with_headers`/`request_raw` +
   `RawHttpResponse` on the trait (Kotlin headers lower-cased,
   duplicates comma-joined; 1 MiB cap + `\n...[truncated]`
   marker); transport errors redacted (`api_key` never reaches
   logs/errors — Q3); a no-redirect client variant serves
   `follow_redirects=false` requests (`RequestBuilder::redirect`
   is unavailable in this reqwest build). `build_tmdb_url`
   changed from percent-encoding to Kotlin's raw join
   (spaces/`&` pinned by test). Totals 340/0/0 (CI-read).
2. **TMDB settings repository** (§3.1): model, per-field
   kv codec, SecureStore user key (importer round-trip
   first), bundled fallback, sync export/replace pure
   functions, `normalizeLanguage`. Pure-helper parity:
   `preferredAgeRatingRegions`, `tmdbImageLanguages`,
   `selectBestLocalizedImagePath` (Kotlin tests exist).
   **Done 2027-01-01**: `TmdbSettingsRepository` in
   `ruvio-metadata::settings` — per-field kv keys
   `settings_tmdb_*_<pid>` (importer names), user key only in
   SecureStore under `tmdb_api_key_<pid>` (importer
   whole-key-secret name, round-trip tested); key structurally
   absent from the settings model, kv, sync export, snapshots
   and errors (failing-store test); sync replace ignores any
   payload `tmdb_api_key` and never touches SecureStore
   (Kotlin `TmdbSettingsRepositoryTest` behaviours ported).
   `normalizeLanguage`/`normalizeTmdbLanguage`,
   `preferredAgeRatingRegions`, `tmdbImageLanguages`,
   `selectBestLocalizedImagePath` ported with Kotlin-test
   expectations (`TmdbImagesTest`, `TmdbAgeRatingsTest`).
   Pre-step 2 also disabled all pulls + `sync_all` (RB-3).
3. **TMDB ID service** (`TmdbService`): correct
   `ensureTmdbId` contract (Q11), caches, `buildTmdbUrl`
   parity with key redaction (§5).
   **Done 2027-01-01**: `ensure_tmdb_id` now mirrors Kotlin
   exactly (ordered prefix strips, `:`/`/` cuts, blank→None,
   all-digits→bare digits — Q11, was `"tmdb:{id}"`, case-
   insensitive `tt…` via find, `tt…` fallback) with tests for
   prefixed/empty/non-numeric inputs; both-direction id caches
   (Kotlin semantics incl. miss-not-cached, `id > 0` pick
   rules, other-type movie→tv fallback, cross-population);
   `enrich_details` parses bare digits. Pre-checks: sync
   replace made rollback-atomic (fail-once kv test);
   `tmdb_api_key_<pid>` clearing on profile deletion found
   nowhere in Kotlin or Rust → BL-4 in `docs/backlog.md`.
4. **TMDB pure mapping core**: response DTOs + decode,
   `buildImageUrl`, `normalizeTmdbLanguage`/`normalizeMetaType`,
   CJK helpers, `buildStandaloneMeta`, `applyEnrichment`,
   episode/recommendation/collection/trailer/person/entity
   mappings. Executed-Kotlin parity over recorded-response
   fixtures (§5).
   **Done 2027-01-01**: `ruvio-metadata::metadata` ports the
   `TmdbMetadataService` mapping surface field-for-field
   (DTOs incl. required-`id` decode-failure mirroring; people
   builders with `resolvePersonName` + English fallback; age
   ratings with preferred-region then first-nonblank fallback;
   episodes/recommendations/collection/trailers sort+group,
   person credits, entity rails/header, localized backdrop).
   Fetch composition is sequential over the same endpoints
   (concurrency + caches are step 5). Pinned by 15
   recorded-response parity fixtures (`parity/fixtures/tmdb/`,
   standalone×8 incl. sparse→null and bare-id→no-request,
   enrich-apply-gates, person×2, backdrop×2, entity-browse,
   entity-rail) executed against the verbatim Kotlin object
   over `ParityHttp`; fixture URLs carry only the
   `parity-test-key` sentinel and CI fails on any other
   `api_key=` value. Kotlin quirks kept for parity are listed
   in the `metadata.rs` header (details-sourced
   `collectionName`, TV-cast-only talk-show exclusion,
   standard-endpoint English fallback, dedupe-before-resolve,
   untrimmed fields). Harness fix en route: `requestedUrls`
   recording is thread-safe (concurrent fetchers raced a
   plain ArrayList). Totals 377/0/0 (CI-read).
5. **TMDB fetch layer**: concurrent fetchers + caches +
   settings gates over the trait; offline mock-transport
   tests mirroring Kotlin mapping tests. Network/concurrency
   itself is mirrored, not executed (§5).
   **Done 2027-01-01**: fetch composition mirrors Kotlin
   concurrency (`tokio::join!` for the six enrichment
   sub-fetches and the person pair; `join_all` for entity
   rails, episode seasons and trailer seasons; the backdrop
   semaphore(4) is held across ensureTmdbId + cache check +
   fetch) and the object caches live in `TmdbCaches`, shared
   across client clones like the Kotlin singleton (Q7-A
   bounds: unbounded except the backdrop cache, 256
   eldest-evict). Keys follow Kotlin and separate language
   (normalized, incl. region) everywhere; three deliberate
   divergences where Kotlin under-separates — the enrichment
   key adds the useCollections/useMoreLikeThis/useTrailers
   gates, the entity header/browse keys add fallbackName.
   Failed or cancelled fetches never cache (the trailer
   primary-videos failure is the one place Kotlin caches a
   failure-degraded result; Rust declines); successful-but-
   empty results cache exactly where Kotlin caches them
   (backdrop null negative-caching, MLT/collection empty
   lists, non-empty-only checks for rails/episodes/person).
   11 new mock-transport tests pin cache hits, retry after
   failure, blank/bad-key recovery, cancelled-backdrop
   non-caching, language/gate key separation, preferCrew
   keying, and the 256 bound. Totals 388/0/0 (CI-read).
6. **Addons manager local core**: storage codec, URL
   normalization/suffix, `AddonCatalogRequirements`,
   list helpers (`enabledAddons` etc.), manager load/add
   (incl. consent gate)/remove/move/toggle, refresh jobs,
   `AddonListRows` pure builder, §3.3 gate. Mirror Kotlin
   `AddonModelsTest`/`AddonEditTest`/`AddonRefreshJobsTest`/
   `AddonEventsTest` (helpers) / manifest-catalog tests.
   **Done 2026-12-31**: `AddonRepository` in
   `ruvio-addons` (clone-coherent manager: load/add incl.
   tracking-consent gate/remove/move/toggle, refresh jobs
   with per-URL single-flight + generation stamps, 500 ms
   push debounce, primary-profile edit gating via
   `resolveEffectiveProfileId`/`canEdit`, generation-stamped
   sync targets for `isCurrent`). Storage codec
   (`KvAddonStorage`) keeps the Kotlin on-device formats
   under the `addons_` importer keys; URL helpers
   (`ensureManifestSuffix`, `normalizeManifestUrl`,
   `dedupeManifestUrls`) byte-match Kotlin. Catalog
   requirement helpers + list helpers ported
   (`AddonModelsTest` mirrored; `displayTitle` blank-tail
   fallback corrected to the `generic_addon` string
   "Addon"). `AddonListRows` pure builder ported (Q10-A;
   the Usenet parameter carries only `addonsAbove`, with
   `BuiltInUsenetOrder.index` ported beside it).
   Manifest-catalog re-verification mirrors
   `AddonManifestParserCatalogTest`; one divergence fixed
   (object/array `default` now yields null per
   `primitiveContent`, previously an error). Sync shapes
   (`AddonRow`/`AddonEdit`/`applyEdits`, pending-edits
   payload) and the manager pull→merge→persist→push cycle
   (exact-count completeness, full-replace ordering,
   account/profile revalidation, §3.3 unreadable-payload
   gate) sit behind an `AddonSyncTransport`
   seam; the app wires a disabled transport (push and
   pull+merge remain off per scope guard). **§3.3 gate
   corrected after acceptance** (`5488ac4`): undecodable
   pending-edits/URL/enabled-state payloads now preserve
   the stored bytes untouched, report `payload_unreadable`,
   and refuse edits and pushes — including after a restart
   (the block is re-derived from the stored bytes at every
   load) — until the bytes are repaired; pull still fetches
   but applying rows is refused. A readable payload owned
   by another account is still dropped silently (Kotlin
   parity) and does not block. The optional
   `AddonEventDispatcher` (step 9) is also ported with
   byte-exact URL tests. One Rust-shape adaptation: the
   sync cycle snapshots state around storage awaits
   (spawned futures must be `Send`; Kotlin's synchronized
   block has no such constraint). Totals 434/0/0
   (CI-read).
7. **Addon full-replace sync** (§3.4): correct `AddonRow`
   pull/push shapes in `ruvio-sync`, pending-edit lifecycle,
   debounce seam, migration + unreadable gates. Mirror
   `AddonSyncTest` scenarios over mock transport.
   **Done 2026-12-31**: `ruvio-sync` addon pull/push now
   carry the Kotlin shapes — pull decodes `AddonRow`s ordered
   by `sort_order` with the exact total from PostgREST
   `Content-Range` (`select_with_count`; `None` mirrors
   `countOrNull()`), push passes the migration gate first,
   then full-replaces via `sync_push_addons` with reindexed
   `sort_order`, the origin client id and the secret-marker
   check. `SupabaseAddonSyncTransport` adapts the client to
   the manager's seam but is NOT wired in `RuvioApp` (the
   disabled transport remains — push/pull+merge stay off in
   the app). All nine `AddonSyncTest` scenarios are mirrored
   over a controllable stub transport (slow/partial/failed
   reads, held/failed uploads, edits during upload, stale
   reorder on a deleted list, guest + foreign-account
   pending, profile-change stale-read discard), plus a
   debounce-coalescing test. Lifecycle loads are phased so
   spawned pull futures stay `Send` (no state guard across
   storage awaits; stale loads dropped by generation check).
   Totals 451/0/0 (CI-read).
   *Pre-step-8 items (2027-01-01):* `push_addons`/`pull_addons`
   are `pub(crate)` in `ruvio-sync` (sole caller: the manager's
   pull→merge→persist→push cycle via
   `SupabaseAddonSyncTransport`; direct push outside the cycle
   is unreachable by construction). `AddonRow` + push-param
   JSON (and `AddonEdit`/`applyEdits`) are now compared against
   **executed Kotlin** (`sync-push-params`/`sync-apply-edits`
   parity fixtures; verbatim `AddonSync.kt` staged with
   compile-only networking shims, networking never executed).
   That comparison caught and fixed a real divergence: the
   Kotlin sealed `AddonEdit` discriminator is the subclass
   FQCN, not the short variant name — Rust serde now renames
   to the FQCNs. Addon sync stays disabled at app wiring
   (`DisabledAddonSyncTransport`) and RB-3 stays open.
   Totals 453/0/0 (CI-read).

8. **CW enrichment cache + projection** (§3.7): importer
   mapping, cache port, overlay + pure projection,
   invalidation callbacks. Mirror
   `ContinueWatchingEnrichmentStorageTest` +
   `WatchProgressMetadataProjection` behaviours.
   **Done 2027-01-01**: importer maps `nuvio_cw_enrichment`
   with `""` prefix (`UNMAPPED_STORES` 14 → 13);
   `ContinueWatchingEnrichmentCache` ported in
   `ruvio-library::cw_enrichment` (AtomicU64 generation,
   equal-payload write skip, `savedVersion`, legacy-key
   removal, malformed = delete-and-treat-empty per Q8);
   pure projection + `ProviderProgressMetadataOverlay` in
   `ruvio-library::metadata_projection` (MetaDetails supplied
   by caller; `needs_remote_metadata_enrichment` gates later
   resolver fetches); `TmdbSettingsRepository::set_api_key`
   fires two injected callbacks on key change only (details
   cache clear via `TmdbClient::clear_caches`, CW
   `clearAll(activeProfile)`), wired in `ruvio-app` (no
   singletons). Kotlin cache/projection tests mirrored
   (12 + 7) + settings callback test. Totals 473/0/0
   (CI-read). *Post-acceptance checks (2027-01-01):* short-
   discriminator audit — Kotlin always wrote the FQCN, queued
   edits are typed values, and the sole Rust writer
   (`encode_pending_edits`) emits FQCN since `2b36cbb`; the
   decoder additionally accepts the short forms via serde
   `alias` so payloads written by pre-fix Rust dev builds
   (step-6 window) cannot trip the §3.3 gate. Concurrent
   save-vs-`clearAll` race test added (gated store:
   `clearAll` serializes behind the in-flight save, stale
   payload removed, late stale-generation save rejected).
   Totals 475/0/0 (CI-read).
9. *Optional, per Q5/Q6:* `AddonEventDispatcher` and/or
   `TmdbCollectionSourceResolver`.

**Phase 4 closed 2027-01-01 at step 8** (`09d5e04`): step 9
not taken — Q5's dispatcher landed in step 6 (`events.rs`;
BL-2 corrected to wiring-only), and Q6's
`TmdbCollectionSourceResolver` stays deferred as BL-3.
Post-close follow-up: BL-6 stale-read window fixed (async
invalidation callbacks awaited by `set_api_key`; totals
477/0/0 CI-read).

## 5. Executed-Kotlin comparison (what, and how secrets stay out)

Compared by **executing verbatim Kotlin in the parity
harness** (Phase 1–3 machinery; manual `parity-capture`
dispatch to regenerate, `expected` never hand-edited):

- TMDB pure helpers: `normalizeTmdbLanguage`,
  `normalizeMetaType`, `normalizeMediaType`,
  `preferredAgeRatingRegions`, `tmdbImageLanguages`,
  `selectBestLocalizedImagePath`, `containsCjkOrHangul`,
  `resolvePersonName`, `isTalkShowGuestAppearance`,
  `discoverResultsContainCjkTitles`,
  `englishDiscoverTitlesById`, `buildImageUrl`,
  `normalizeLanguage`.
- `buildTmdbUrl`: executed with a sentinel key; the harness
  replaces the sentinel with `REDACTED` in `expected`, and
  the Rust test redacts identically before comparing. **No
  key material in fixtures.**
- Non-network half of `ensureTmdbId` (prefix stripping,
  digit/blank paths) and the DTO decoders + pure mappings:
  `buildStandaloneMeta`, `applyEnrichment`, episode/
  recommendation/collection/trailer/person-credit/entity
  mappings, driven by **recorded TMDB responses with
  secrets removed** (§ below).
- Addons pure helpers: manifest-parser catalog edges,
  transport URLs (already fixtured), `AddonCatalogRequirements`,
  `ensureManifestSuffix`/`normalizeManifestUrl`,
  `applyEdits`, list-row builder, `libraryVideoIdChunks`/
  `buildAddonEventUrl` (if Q5 includes them).

Recorded-response protocol: capture responses once (details,
credits/aggregate, images, ratings/release-dates, videos,
recommendations, collection, season, person/combined-credits,
discover, find/external-ids; addon manifest/catalog/meta
samples) using a throwaway/sentinel key, then scrub before
committing: strip request URLs and query strings anywhere,
`api_key`/token values, Authorization/cookie data, account
ids. Scrubbed JSON becomes fixture *inputs* only; `expected`
is Kotlin-generated. A CI grep gate fails the build if any
fixture matches `api_key=` / `Authorization` patterns.

**Not** execution-compared (mirrored by reading Kotlin +
Rust tests over `MockHttpClient`/`MemoryStore`/`ManualClock`):
all repository/manager behaviour, refresh-job and push
debounce timing, fetch concurrency and cache timing, the
sync RPC sequence, settings storage actuals (Robolectric
tests mirrored), and anything UI/platform (OkHttp/Ktor
actuals, disk cache, DNS).

## 6. Verification and reporting

- CI only (no sandbox Rust toolchain): `cargo check`,
  workspace tests, cargo-ndk arm64, parity workflow.
- **Test totals are read from CI output** (a TEMP diag
  workflow parses the `cargo test` step output and emits
  the totals as annotations, then the diag workflow is
  removed) — totals are never summed from previous reports.
- Expected outputs are regenerated only via manual
  `parity-capture` dispatch (bot commits fixtures + hashes).

## 7. Open questions (options, proposed defaults, risks)

**Approved 2027-01-01 with the proposed defaults** (Q1 A, Q2 A,
Q3 A, Q4 A, Q5 B, Q6 B, Q7 A, Q8 A, Q9 A, Q10 A, Q11 A, Q12 A).
Q5/Q6 deferrals are recorded as BL-2/BL-3 in `docs/backlog.md`.
Pre-step audit results (push-shape disables, Q3/Q11 conditions)
are in §3.9.

### Q1 — Bundled TMDB key source

Kotlin bakes `TmdbConfig.API_KEY` from `local.properties`
at build time; it ships inside every binary. Rust today:
`RuntimeConfigs` env. **Options:** A. Inject at
composition from build env (`RUVIO_TMDB_API_KEY`) — proposed
default; keeps parity, CI-secret friendly. B. Drop the
bundled fallback (user key required) — cleaner secret
posture, breaks Kotlin's out-of-box enrichment. C. Embed
via `option_env!` at compile time — same exposure as
Gradle, harder to rotate. **Risk:** A/C ship an extractable
key (true of Kotlin today); B risks empty-metadata UX
regression. *Default: A.*

### Q2 — Settings storage granularity + SecureStore key

Importer writes `Secure{key: "tmdb_api_key_<pid>"}` and kv
`settings_tmdb_<field>_<pid>`. **Options:** A. Per-field kv
keys + SecureStore key verbatim (proposed default; mirrors
actuals, sync export is a pure projection). B. One settings
JSON document in kv (whole doc unreadable on any corruption;
diverges from importer keys). **Risk:** A must verify the
importer key names compose exactly (step-2 gating test);
B risks stranded imported keys. *Default: A.*

### Q3 — `buildTmdbUrl` encoding

Kotlin joins `key=value` raw; current Rust percent-encodes.
**Options:** A. Mirror Kotlin raw join (parity; proposed
default — values are ids/language codes/`include_image_language`
lists, none needing encoding; a future value with `&` would
break identically in both). B. Percent-encode (safer
generally, permanent parity divergence, fixture-redaction
harder). *Default: A.*

### Q4 — Oversized text responses

Android truncates + marker; iOS uncapped; Phase 2 trait
returns `TooLarge`. **Options:** A. Keep `TooLarge` →
callers map to None/empty (proposed default; Phase 2
stance). B. Truncate + `"\n...[truncated]"` for byte parity
(JSON parse then fails → None anyway; only log-visible
difference). *Default: A.*

### Q5 — `AddonEventDispatcher` scope

**Options:** A. Full dispatcher in Phase 4 step 9 (needs
player/library mutation hooks + `ServerItemRef` guard type;
Phase 3 repositories already return changed items to hook).
B. Pure helpers only now (`libraryVideoIdChunks`,
`buildAddonEventUrl` — parity-fixtured), dispatcher deferred
to tracking/player phase — proposed default. **Risk:** B
leaves tracking addons silent until their phase; A pulls
playback wiring into Phase 4. *Default: B.*

### Q6 — `TmdbCollectionSourceResolver`

720-line collections-owned TMDB consumer (§2.3). **Options:**
A. Phase 4 step 9. B. Defer to collections phase — proposed
default (its sources/presets/paging belong with collection
sync, a later phase; Phase 4's entity-browse API covers the
shared TMDB surface). **Risk:** B delays TMDB collections
browsing; A expands Phase 4 across a feature boundary.
*Default: B.*

### Q7 — Cache bounds

Kotlin: ID caches and most metadata caches unbounded;
backdrop capped at 256 (eldest evict). **Options:** A.
Mirror exactly (proposed default — parity of behaviour,
memory growth bounded in practice by session length). B.
Bounded LRU everywhere (safer memory, observable eviction
differences). *Default: A; revisit with profiling.*

### Q8 — CW enrichment cache malformed payloads

Kotlin deletes the key and treats the snapshot as empty.
Phase 3's unreadable rule preserves bytes — but this cache
is regenerable derived data, not user data. **Options:**
A. Mirror Kotlin (proposed default). B. Preserve-bytes
gate. **Risk:** A loses a corrupt snapshot that could have
been inspected; B strands a stale cache until manual clear.
*Default: A (difference from §3.3 is deliberate and scoped
to this cache).*

### Q9 — TMDB settings sync surface

Kotlin storage exports/replaces a sync payload (minus the
key). Ruvio sync wiring is a later phase. **Options:** A.
Port pure export/replace now, wire later (proposed
default; cheap, keeps keys identical to importer layout).
B. Defer entirely to sync phase. *Default: A.*

### Q10 — Addon list rows and Usenet

`buildAddonListRows` is pure given an optional Usenet
sources value. **Options:** A. Port the pure builder with
the sources parameter (nullable), skip Compose/move glue
(proposed default). B. Defer with Usenet phase. *Default: A.*

### Q11 — `ensureTmdbId` return contract

Kotlin returns bare digits (`"550"`); current Rust returns
`"tmdb:550"` and its only internal caller strips the
prefix. **Options:** A. Fix to Kotlin contract + update
callers (proposed default; parity fixtures lock it). B.
Keep Rust-internal prefixed form (permanent divergence at
every future call site). **Risk:** A touches `ruvio-app`
wiring; B compounds. *Default: A.*

### Q12 — Push-debounce / scheduler seam

Kotlin: coroutine `delay(500)` + job-identity guard.
**Options:** A. Small `Scheduler`/`Delay` trait injected
into the manager; prod impl = tokio sleep, tests =
manual-clock-driven (proposed default; deterministic
`AddonSyncTest` mirrors). B. `tokio::spawn`+sleep inline
(real-time tests, flaky). *Default: A.*

## 8. Non-goals respected

No UI, no Kotlin changes, no new dependencies (reqwest/
trait work uses existing crates), no tracking/metadata
providers beyond TMDB, no details-repository wiring, no
Phase 5+ modules, RB-1/RB-2 recorded not solved. BL-1
(shuffle resume, proposed phase 4.5) is backlog-only.
