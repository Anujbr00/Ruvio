# Phase 5 design — Debrid (read-only resolution first)

Status: **steps 1–2 implemented** (step 1 accepted; step 2
approved 2027-01-01, verified 496/0/0) with decisions:
Q2 device sign-in exempt from the mutations gate, Q3
`unrestrict/link` mutating, Q4 API keys excluded from sync
(preserved on replace) — see §6. Steps 3+ await approval.
Phase 4 closed at step 8 (`docs/phase4-design.md`). Build-plan
directive (`docs/Ruvio_build_plan_v3.md` §Phase order):

> 5. Debrid: read-only resolution first, tokens in the secret store.

Two approval conditions shape this design:

1. **Token audit first.** The importer's handling of every
   debrid token-bearing key is audited (§3.1), and the first
   implementation step (§4 step 1) lands classifier fixes, a
   migration, and a kv scrub before any debrid runtime code
   reads or writes these keys.
2. **Every provider endpoint is classified** read-only vs
   account-mutating (§3.3). Mutating endpoints — including
   instant playback preparation — are **disabled by default**
   behind an explicit opt-in (§3.3 gate semantics).

## 1. Scope and rules

- **Read-only resolution first.** Phase 5 ports settings,
  cache-availability checks, cloud listing, and link minting
  for already-present content. Flows that change the user's
  debrid account exist in the port but refuse to run until the
  user opts in (§3.3).
- **Tokens live only in `SecureStore`.** API keys and pending
  device-authorization payloads are never written to the kv
  store, never logged, never in errors, never in fixtures
  (sentinel values only), following the Phase 4 TMDB key rules
  (design §3.1 there). Torbox puts its token in a query string
  (`requestdl?token=…`); those URLs get the same redaction
  discipline as TMDB `api_key` URLs (§3.5).
- **Offline tests only.** Provider HTTP is exercised through
  `MockHttpClient` with canned responses. The debrid pure
  parts are covered by Rust unit tests mirroring the Kotlin
  commonTest suites; the executed-Kotlin parity harness
  carries no debrid scenarios (§5 correction). No test touches Torbox,
  Premiumize, or Real-Debrid networks.
- **Exclusions:** torrent downloading/streaming playback
  wiring (`features/downloads`, player phase), P2P
  (`features/p2p`, Phase 7), cloud-library browsing UI,
  debrid settings UI, and server sync of debrid credentials
  (Phase 6 / RB-3; see Q4). Usenet search already exists
  (`ruvio-usenet`); Torbox usenet *cloud listing* is in scope
  as a read-only endpoint, usenet downloading is not.

## 2. Inventory

### 2.1 `features/debrid` (commonMain, 18 files, ~4,600 lines)

| Kotlin file | Contents | Rust today |
|---|---|---|
| `DebridProvider.kt` | Registry: Torbox + Premiumize (`DeviceCode`, all 4 capabilities), RealDebrid (hidden, `ClientResolve` only); `configuredServices`, `preferredResolverService`, name/id fallbacks | **Ported** (`ruvio-models::debrid`, Phase 1) |
| `DebridSettings.kt` | Settings model: `providerApiKeys` map, stream filters/sort/preferences/templates, derived gates (`canResolvePlayableLinks`, `canUseCloudLibrary`, …) | **Ported** as model (`ruvio-models::debrid`); no repository |
| `DebridSettingsStorage.kt` + android/ios actuals | Per-field load/save × ~20 keys (§2.2); `exportToSyncPayload` / `replaceFromSyncPayload` (**sync payload includes API keys**) | Importer mapping only (`nuvio_debrid_settings` → `Kv("settings_")`, Phase 2) |
| `DebridSettingsRepository.kt` (562) | Singleton snapshot/publish, setters, credential validation entry (`DebridCredentialValidator`) | **Missing** |
| `DebridApiClients.kt` (597) | Torbox / Premiumize / RealDebrid REST clients over `httpRequestRaw`; cloud paging with limit-halving retry | **Missing** |
| `DebridProviderApis.kt` (424) | Per-provider flows: validate, device auth (start/redeem), `resolveClientStream` chains, Premiumize direct-download | **Missing** |
| `DebridApiModels.kt` (252) | Wire DTOs (envelopes, device auth, torrent/file/link shapes) | **Missing** (stream-side shapes partially in `ruvio-models`) |
| `DirectDebridResolver.kt` (386) | `DirectDebridPlaybackResolver`: in-flight dedupe, resolved-link cache (TTL 15 min), manager over provider APIs | **Missing** |
| `DirectDebridStreamPreparer.kt` (205) | Instant playback preparation: background pre-resolve of top-`limit` candidates (cap 5) | **Missing** |
| `LocalDebridService.kt`, `LocalDebridAvailabilityService.kt` | Cache-availability checks (Torbox/Premiumize only) feeding stream rows | **Ported** (step 7, `availability` module) |
| `DebridFileSelectors.kt` (191) | Torbox/Premiumize/RealDebrid file picking (season/episode/release rules); tests exist | **Missing** |
| `DebridMagnetBuilder.kt` | Magnet URI from infohash + trackers | **Missing** (logic partially inline in `DebridProviderApis.buildMagnetUri`) |
| `DebridUrlEncoding.kt` | Path/form encoding helpers | **Missing** (equivalents exist for addons) |
| `DebridStreamFormatter.kt` (203) + `…FormatterDefaults.kt` | Name/description template rendering; defaults module (tests exist) | **Missing** |
| `DebridStreamTemplateEngine.kt` (396) | Template engine for stream row formatting | **Missing** |
| `DebridStreamPresentation.kt` (539) | Stream filtering/sorting/limiting by settings (`maxResults`, quality/DV/HDR/codec filters); tests exist | **Missing** |

Generated config: `PremiumizeConfig.CLIENT_ID` is baked at
build time from `local.properties` (`PREMIUMIZE_CLIENT_ID`,
`composeApp/build.gradle.kts:177`), mirroring `TmdbConfig`.
Blank client id makes Premiumize sign-in throw in Kotlin
(`DebridProviderApis.kt:191`).

### 2.2 Settings storage keys (exact; suffix `_<profileId>` via `ProfileScopedKey.of`)

Prefs file `nuvio_debrid_settings` (Android) / same keys in
UserDefaults (iOS). Base keys from
`DebridSettingsStorage.android.kt` / `.ios.kt`:

| Base key | Value | Secret today? |
|---|---|---|
| `debrid_enabled` | bool | no |
| `debrid_cloud_library_enabled` | bool | no |
| `debrid_preferred_resolver_provider_id` | string | no |
| `debrid_torbox_api_key` | **token** | **yes** (`api_key` substring) |
| `debrid_real_debrid_api_key` | **token** | **yes** |
| `debrid_<provider>_api_key` (generic fallback, e.g. `debrid_premiumize_api_key`) | **token** | **yes** |
| `debrid_pending_device_authorization_<provider>` | JSON session incl. `deviceCode` | **NO — gap (§3.1)** |
| `debrid_instant_playback_preparation_limit` | int | no |
| `debrid_stream_max_results`, `…_sort_mode`, `…_minimum_quality`, `…_dolby_vision_filter`, `…_hdr_filter`, `…_codec_filter` | int/string filters | no |
| `debrid_stream_preferences` | JSON string | no (leaf scan applies) |
| `debrid_stream_name_template`, `debrid_stream_description_template` | strings (may embed URLs) | no (URL scan applies) |
| `debrid_format_server_results` | bool | no |

`providerApiKeyKey(id)` normalizes the provider id
(`byId()?.id` else lowercase/sanitized) and maps torbox →
`debrid_torbox_api_key`, realdebrid →
`debrid_real_debrid_api_key`, else `debrid_<id>_api_key`.
Pending keys: `debrid_pending_device_authorization_<provider>`.

### 2.3 Adjacent consumers (boundary)

- `features/streams`: `StreamItem.clientResolve` (magnet/infohash/
  sources) is the resolver input; `StreamDebridCacheState` the
  availability display state. Models exist in `ruvio-models`;
  streams-phase wiring is later.
- `features/cloud`: cloud-library models partially ported in
  `ruvio-models::debrid` (header cites `CloudLibraryModels.kt`);
  browsing UI excluded here.
- `core/sync/ProviderCredentialSync.kt`: imports debrid
  settings — debrid credentials participate in provider
  credential sync in Kotlin (Phase 6 / RB-3; Q4). At rest,
  tokens are only ever written via `DebridSettingsStorage`
  (audited: no other writer).

## 3. Design

### 3.1 Token audit findings (importer today)

Importer mechanics (Phase 2, `crates/ruvio-storage/src/migration.rs`):
whole-key secrets (`is_secret_key`: segment match against
token/password/passwd/pin/secret/credential(s)/apikey/auth, or
`api_key`/`api-key` substring) route to `SecureStore` under the
**original key name** with no kv entry; nested JSON leaves and
URL-embedded secrets are extracted to `<key>#<path>` derived
secure keys with markers left in kv; normal reads go through
`RehydratingStore` (stitching).

Findings for debrid keys:

1. **API keys are already Secure-only.** All three provider
   key forms contain `api_key` → classified secret → imported
   to SecureStore as `debrid_torbox_api_key_<pid>`,
   `debrid_real_debrid_api_key_<pid>`,
   `debrid_premiumize_api_key_<pid>` (and generic
   `debrid_<id>_api_key_<pid>`). No kv copy exists. ✓
2. **Pending device-authorization payloads are NOT classified
   — the gap.** Key segments (`debrid`, `pending`, `device`,
   `authorization`, provider) match no secret segment
   (`authorization` ≠ `auth`); leaf keys `deviceCode`/`userCode`
   likewise match nothing. The persisted
   `DebridDeviceAuthorization{providerId, deviceCode, userCode,
   verificationUrl, friendlyVerificationUrl, intervalSeconds,
   expiresAt}` JSON therefore lands **in plaintext kv**
   (`settings_debrid_pending_device_authorization_<provider>_<pid>`).
   A live `deviceCode` is a credential precursor (exchanges for
   an access token once approved), so this is token material
   at rest in kv. The `accessToken` result is never persisted
   in the pending payload (it becomes the provider API key,
   finding 1). ✗
3. **Blast radius of the fix is small.** Repo-wide sweep of
   prefs-key constants: `authorization` appears as a key
   segment only in the debrid pending prefix (Android + iOS
   actuals). Adding an `authorization` segment rule therefore
   reclassifies only these keys across all stores (to be
   re-verified by a sweep test in step 1).
4. **No Rust runtime has written debrid keys.** There is no
   debrid settings repository yet, so every kv debrid entry
   today is migration-owned (manifest `Owned`), never
   `Dirty`/`Foreign` — a rerun-based migration is
   deterministic. (The scrub spec in §3.2 still handles
   `Dirty` defensively.)
5. **Sync payload includes API keys.** Kotlin
   `exportToSyncPayload` puts every provider API key into the
   settings sync payload, and `replaceFromSyncPayload`
   restores them (unlike the TMDB key, excluded from sync).
   Phase 6 decides Rust's stance (Q4); Phase 5 runtime must
   not log or fixture the payload.
6. **Torbox `requestdl` URLs carry `?token=<apiKey>`.**
   Any URL reaching logs/errors must redact `token` values
   (extend the Phase 4 redaction set; §3.5).

### 3.2 Step 1 spec: classifier fix + migration + kv scrub

First implementation step, before any debrid runtime code:

- **Classifier**: add `authorization` to the secret-segment
  list in `is_secret_key` (whole-segment match). Effect:
  `debrid_pending_device_authorization_<provider>_<pid>`
  (and its JSON leaves, moot once whole-key) classify secret.
  Sweep test pins that no other inventoried Kotlin prefs key
  changes class (enumerate key constants from the actuals:
  every store's `*Key` consts; assert classification is
  unchanged outside the debrid pending prefix).
- **Migration on importer rerun**: with the new classifier,
  rerun plans the pending-auth keys as whole-key Secure
  writes and deletes the stale kv entries via existing
  reconciliation (manifested-and-not-in-plan kv keys are
  removed when `Owned`). **Ordering hazard found in audit:**
  generic reconciliation deletes vanished kv keys *before*
  writing planned secure entries; a crash in between loses
  the value on stores without the legacy source to re-import
  from. The scrub therefore must not rely on that ordering:
  - **Scrub pass (explicit, runs as part of migration for
    the `nuvio_debrid_settings` store):** for each manifested
    kv entry whose *source* key is now secret-classified:
    1. read current kv text; if it contains secret markers,
       stitch via `RehydratingStore` logic first (value is
       the true plaintext);
    2. write the value to SecureStore under the whole-key
       name (same name the planner uses);
    3. only then remove the kv entry;
    4. update manifest hashes (plan-first persist, as the
       importer does throughout, so a crash replays
       idempotently: re-stitching a marker-only or absent kv
       entry is safe).
  - `Dirty` kv entries (runtime-edited — impossible for
    debrid today, handled anyway): stitch, secure-write,
    kv-delete, with the hash recorded; never silently keep
    plaintext token material in kv. `Foreign` entries are
    untouched (not ours to move) but reported.
  - **Tombstones respected**: keys in `deleted_kv` (Ruvio
    deleted post-migration) are not resurrected into Secure.
    Note the audit found a latent hole: whole-key secure ops
    for reclassified keys are not currently tombstone-checked
    against `deleted_kv` on the generic path — the scrub
    (and the planner path) must treat a `deleted_kv` source
    as tombstoned for its secure counterpart too.
- **Substitute-value safety**: scrub writes are
  secret-before-delete, matching the importer's
  secrets-before-kv-entry rule. The kv file never contains
  the token at any observable point after step 1 (and during
  the scrub only the pre-existing plaintext that step 1
  exists to remove).
- **Tests (step 1 acceptance)**: import fixture carrying
  all three API keys, two pending-auth payloads, a template
  with `?api_key=` in a URL, and plain settings → assert
  (a) SecureStore holds keys under expected names;
  (b) a dump scan finds **no token substring anywhere in
  kv** (values or markers); (c) rerun is a no-op (byte-equal
  stores); (d) classifier-change migration: pre-seed an
  owned kv pending-auth entry + manifest (simulating a
  pre-fix import), run migration → entry moved to Secure,
  kv entry gone; (e) dirty-entry handling per spec;
  (f) tombstoned pending-auth key is not resurrected.
- **Startup trigger (step 2 finding):** the rerun scrub above
  only fires when a shell reruns the importer — `RuvioApp::open`
  never did, so an existing migrated install would keep kv
  plaintext indefinitely. `RuvioApp::open` now runs
  `run_one_time_secret_kv_scrub` on the base store before the
  `RehydratingStore` wrap: versioned marker
  (`__ruvio_secret_kv_scrub_v1__`), manifested + pending-shaped
  candidates, plan-first manifest, tombstone-safe, secure-wins
  on Dirty/Foreign, marker written last (crash → idempotent
  rerun). Whole-key marker entries are skipped (no plaintext).
- **Runtime contract after step 1**: API keys and pending
  payloads are read from SecureStore under importer names
  (`debrid_<provider>_api_key_<pid>`,
  `debrid_pending_device_authorization_<provider>_<pid>`);
  never via kv. Non-secret settings read kv
  `settings_debrid_…` through `RehydratingStore`.

### 3.3 Endpoint classification and the mutation gate

Classification rule: **mutating** = creates, modifies, or
deletes server-side account state (torrents/transfers, file
selection, authorization sessions/grants), or initiates
server-side fetching/preparation of content into the account.
Hosting a POST is not sufficient (cache checks are POST
queries). **Read-only** = pure queries and ephemeral link
minting for content already in the account.

| # | Provider | Endpoint | Kotlin fn | Class | Rationale |
|---|---|---|---|---|---|
| 1 | Torbox | `GET /v1/api/user/auth/device/start?app=` | `startDeviceAuthorization` | **Mutating (auth-exempt)** | creates pending device-auth session |
| 2 | Torbox | `POST /v1/api/user/auth/device/token` `{device_code}` | `redeemDeviceAuthorization` | **Mutating (auth-exempt)** | credential issuance (access token) |
| 3 | Torbox | `GET /v1/api/user/me` | `validateApiKey` | Read-only | account read |
| 4 | Torbox | `POST /v1/api/torrents/checkcached?format=object` `{hashes[]}` | `checkCached` | Read-only | cache query (POST form) |
| 5 | Torbox | `POST /v1/api/torrents/createtorrent` (multipart; `add_only_if_cached=true`) | `createTorrent` | **Mutating** | adds torrent to account (cache-gated, but still account state) |
| 6 | Torbox | `GET /v1/api/torrents/mylist?id=&bypass_cache=true` | `getTorrent` | Read-only | torrent read |
| 7 | Torbox | `GET /v1/api/torrents/mylist?offset&limit` (paged) | `listCloudTorrents` | Read-only | cloud list |
| 8 | Torbox | `GET /v1/api/usenet/mylist` (paged) | `listCloudUsenet` | Read-only | cloud list |
| 9 | Torbox | `GET /v1/api/webdl/mylist` (paged) | `listCloudWebDownloads` | Read-only | cloud list |
| 10 | Torbox | `GET /v1/api/torrents/requestdl?token=&torrent_id=&file_id=` | `requestDownloadLink`, `requestCloudTorrentDownloadLink` | Read-only | mints download link; **token in query — redact** |
| 11 | Torbox | `GET /v1/api/usenet/requestdl?…` | `requestCloudUsenetDownloadLink` | Read-only | link minting; redact token |
| 12 | Torbox | `GET /v1/api/webdl/requestdl?…` | `requestCloudWebDownloadLink` | Read-only | link minting; redact token |
| 13 | Premiumize | `POST /token` (`response_type=device_code`) | `startDeviceAuthorization` | **Mutating (auth-exempt)** | creates device-auth session |
| 14 | Premiumize | `POST /token` (`grant_type=device_code`) | `redeemDeviceAuthorization` | **Mutating (auth-exempt)** | credential issuance |
| 15 | Premiumize | `GET /api/account/info` | `validateApiKey`/`accountInfo` | Read-only | account read |
| 16 | Premiumize | `GET /api/item/listall` | `listAllItems` | Read-only | cloud list |
| 17 | Premiumize | `GET /api/item/details?id=` | `itemDetails` | Read-only | item read |
| 18 | Premiumize | `POST /api/transfer/directdl` `{src}` | `directDownload` | **Mutating** | creates transfer server-side when source uncached; the instant-prep workhorse |
| 19 | Premiumize | `POST /api/cache/check` `items[]` | `checkCache` | Read-only | cache query (POST form) |
| 20 | RealDebrid | `GET /user` | `validateApiKey` | Read-only | account read |
| 21 | RealDebrid | `POST /torrents/addMagnet` | `addMagnet` | **Mutating** | creates torrent in account |
| 22 | RealDebrid | `GET /torrents/info/{id}` | `getTorrentInfo` | Read-only | torrent read |
| 23 | RealDebrid | `POST /torrents/selectFiles/{id}` | `selectFiles` | **Mutating** | changes torrent file-selection state |
| 24 | RealDebrid | `POST /unrestrict/link` | `unrestrictLink` | **Mutating (gated)** | mints hosted link; consumes metered traffic quota (Q3: classified mutating) |
| 25 | RealDebrid | `DELETE /torrents/delete/{id}` | `deleteTorrent` | **Mutating** | destructive; Kotlin uses it only to clean up its own just-added torrent on resolve failure |

Row 24 was the one judgment call (`unrestrict/link` persists
no account objects but consumes metered quota); resolved
2027-01-01 (Q3): **mutating**. Device-auth rows (#1, #2, #13,
#14) are mutating by nature but **exempt from the gate**
(user-initiated sign-in, Q2) — see gate semantics below.

**Flow mapping** (which classes each Kotlin flow traverses):

| Flow | Endpoints | Gate consequence |
|---|---|---|
| Availability check (`LocalDebridService.checkCached`) | #4 Torbox, #19 Premiumize (RD: none) | read-only ✓ always available |
| Credential validation (`DebridCredentialValidator`) | #3, #15, #20 | read-only ✓ |
| Cloud listing + cloud links | #7–12, #16–17 | read-only ✓ |
| Device sign-in (start + redeem/poll) | #1–2, #13–14 | mutating class, **auth-exempt from gate (Q2)** |
| Client resolve, Torbox | #5 → #6 → #10 | mutating (#5) |
| Client resolve, Premiumize | #18 | mutating |
| Client resolve, RealDebrid | #21 → #22 → #23 → #22 → #24 (+ #25 cleanup) | mutating (#21, #23, #24, #25) |
| **Instant playback preparation** (`DirectDebridStreamPreparer`) | background loop over client-resolve chains above | **mutating operation — disabled by default (own gate, below)** |

**Gate semantics (proposed):**

- New persisted setting `allow_account_mutations`
  (kv `settings_debrid_allow_account_mutations_<pid>`),
  **default `false`**. This is a deliberate divergence: Kotlin
  has no equivalent (its `enabled` only toggles the feature).
  When `false`:
  - clients refuse to issue any Mutating endpoint (#1, #2, #5,
    #13, #14, #18, #21, #23, #25) — no network call is made;
  - resolve returns the Kotlin `Stale` result (stream not
    playable via debrid) rather than an error, so stream lists
    degrade exactly like uncached content;
  - availability checks, validation, cloud listing/links, and
    link minting for already-present torrents (#10–12) keep
    working.
- **Instant playback preparation** is double-gated: it
  requires mutations opted in *and* its own
  `instantPlaybackPreparationLimit > 0` (Kotlin default 0 =
  off, cap 5). With mutations off, the preparer is a no-op
  even if the limit is raised. (Kotlin's preparer itself only
  stops at `limit <= 0` / `!canResolvePlayableLinks`; the
  mutations check is the Rust addition.)
- The gate is consulted at the client layer (single choke
  point per provider client), so future callers cannot bypass
  it accidentally. Tests pin: with gate off, a resolve attempt
  performs **zero** HTTP requests (MockHttpClient recorder
  empty) and returns `Stale`.
- **Device sign-in is exempt (Q2, resolved 2027-01-01):**
  rows #1/#2/#13/#14 may run with the gate off, because they
  only execute on explicit user action in the sign-in UI —
  never in background flows (resolver/preparer/availability
  never call them). The exemption is structural: auth methods
  live on separate client entry points that do not consult
  the gate; content-mutating methods do. Everything else
  mutating stays gated, `unrestrict/link` included (Q3).
- **`deleteTorrent` restriction (binding, step 4):** the
  RealDebrid cleanup delete may only ever target a torrent ID
  created by `addMagnet` *within the same resolve flow*
  (Kotlin already only calls it that way — failure-path
  cleanup of its own just-added torrent,
  `DebridProviderApis.kt` RealDebrid branch). Rust enforces
  it by type: `addMagnet` returns a flow-minted token type
  (e.g. `CreatedTorrent`, fields private to `ruvio-debrid`),
  and `deleteTorrent` accepts only `&CreatedTorrent` — raw
  IDs from settings, streams, or cloud listings are
  unrepresentable at that call site. Exactly one cleanup
  call site (resolve failure path). Step 4 tests pin:
  (a) failure after add → exactly one DELETE, for the
  flow-created ID; (b) success → zero DELETEs;
  (c) gate off → no add, no delete (zero requests);
  (d) no public API accepts an arbitrary ID for deletion.

### 3.4 Settings repository port

Port `DebridSettingsRepository` following the Phase 4
`TmdbSettingsRepository` pattern (which itself mirrors this
Kotlin shape):

- Per-field kv codec over the §2.2 keys via the importer
  `settings_` prefix + profile scoping; defaults from
  `DebridSettings.kt` (enabled=false, cloudLibraryEnabled=true,
  limit=0, maxResults=0, templates from formatter defaults…).
- **API keys never in kv**: `set_api_key(provider, value)`
  writes SecureStore under the importer whole-key name
  (`debrid_<provider>_api_key_<pid>` — reuse Kotlin's
  `providerApiKeyKey` normalization incl. torbox/realdebrid
  special cases and the generic fallback); blank clears.
  `api_key_for(provider)` reads SecureStore per call
  (trimmed, `""` when absent) — the credential accessor the
  clients use. Pending device-authorization payloads
  read/write/remove SecureStore likewise (§3.2 contract).
- Snapshot: Kotlin's snapshot *contains* `providerApiKeys`.
  For Rust, the snapshot struct is the already-ported
  `ruvio_models::DebridSettings` (field present). Proposed:
  repository populates it in memory only (Kotlin parity for
  pure helpers like `configuredServices(settings)`), with a
  redacting `Debug` impl and a rule that snapshots are never
  serialized whole — sync export is built field-by-field
  (§3.1 finding 5 / Q4). Alternative blunter option in Q5.
- Setters mirror Kotlin early-return-on-unchanged semantics
  where they exist; `replace_from_sync_payload` ports the
  Kotlin remove-then-apply shape for non-key fields with the
  Phase 4 rollback-atomicity precedent (BL-5 applies equally;
  crash-atomicity stays a sync-phase decision). **Q4
  (resolved 2027-01-01): API keys are excluded from sync** —
  `export_to_sync_payload` omits provider key fields, and
  replace *preserves* local SecureStore keys (any key fields
  present in an incoming payload are ignored), following the
  TMDB precedent over Kotlin's include-and-restore (§3.1.5).
  A documented divergence; credential sync itself remains
  Phase 6/RB-3.
- No invalidation callbacks needed: there is no cross-cache
  keyed on the debrid key (availability results are
  per-stream-row ephemeral; resolved-link cache TTL is
  15 min — §3.6).

### 3.5 Provider clients (read-only core)

New crate `ruvio-debrid` (anticipated by the
`ruvio-models::debrid` header comment; Q1) over the Phase 4
`HttpClient` trait (`request_raw` with bounded bodies;
Torbox cloud pages raise the byte cap to 16 MiB mirroring
Kotlin `cloudListResponseMaxBytes`, with the limit-halving
retry on truncation marker — Kotlin `fetchTorboxCloudPages`).

- DTOs port `DebridApiModels.kt` (Torbox envelope
  `{success,data,error,detail}`, Premiumize
  `{status,…}`, RD flat bodies), decode-tolerant like Kotlin
  (`ignoreUnknownKeys`; failures → `null` body → flow-level
  `Stale`/`Error` mapping preserved).
- Read-only surface first: validate (#3/#15/#20), cache
  checks (#4/#19), torrent info (#6/#22), cloud lists
  (#7–9/#16/#17) with paging, link minting (#10–12/#24).
- **Redaction**: Torbox requestdl URLs embed `token=…` in
  the query. Extend the shared URL redactor's parameter set
  (`token` already redacted by the migration URL scanner;
  the net-layer redactor must match) and pin tests: no error
  string, log line, or fixture contains a sentinel token.
  Auth elsewhere is `Authorization: Bearer …` (header, never
  logged by construction).
- Mutating methods exist in the client (for parity of flow
  code) but pass through the §3.3 gate check as their first
  statement.

### 3.6 Resolver, preparer, availability

- `DirectDebridPlaybackResolver` port: cache-keyed resolved
  link cache (TTL `15 * 60 * 1000` ms, injected clock per
  Phase 3 Q2 pattern — no `Instant::now` inside rules),
  in-flight dedupe per cache key, `forceRefresh` eviction,
  result taxonomy `Success | NotCached | Stale | Error`
  preserved (401/403 → `Error`, 409 Torbox-create → `NotCached`,
  Premiumize cache-miss message → `NotCached`, RD delete-cleanup
  on failure — itself mutating-gated: if the gate is off the
  whole RD chain already refused at `addMagnet`, so cleanup
  only runs in opted-in flows).
- Provider resolve chains port verbatim from
  `DebridProviderApis.kt` incl. magnet building
  (`xt=urn:btih:<hash>` + distinct non-`dht:` trackers,
  tracker prefix stripped) and Torbox `add_only_if_cached=true`.
- Preparer: candidate prioritization (existing Kotlin
  ordering rules), background budget (Kotlin's local budget
  counter), double gate per §3.3. In Phase 5 the preparer is
  library API only (no player wiring yet).
- Availability: `LocalDebridService.checkCached` semantics —
  Torbox hashes normalized (trim/lowercase/distinct),
  Premiumize sources trimmed; RD has no check (availability
  for RD streams derives from stream-side cache state, as in
  Kotlin).

### 3.7 Pure helpers and stream presentation

- File selectors ×3 (`DebridFileSelectors.kt`): mirror
  `DebridFileSelectorTest` + `DebridFileSelectorReleaseTest`.
- `DebridMagnetBuilder` + `DebridUrlEncoding`: pure; the
  module also feeds other features in Kotlin — port the
  debrid-used surface.
- Formatter/defaults/template engine/presentation: mirror
  `DebridStreamFormatterDefaultsTest` +
  `DebridStreamPresentationTest`; Rust unit tests mirror the
  Kotlin commonTest suites directly (the executed-Kotlin
  parity harness carries no debrid scenarios — §5 correction). Settings-driven filtering order
  (maxResults → sort → quality/DV/HDR/codec filters →
  per-resolution/quality caps → size bounds → templates)
  ported as in Kotlin.

### 3.8 Device authorization

- Start/redeem per provider (#1/#2/#13/#14); Torbox token
  result mapping from message substrings/statuses and
  Premiumize OAuth error mapping ported as-is
  (`authorization_pending`/`slow_down` → Pending,
  `invalid_grant`/`expired_token` → Expired, HTTP
  404/409/425 → Pending, 410 → Expired Torbox-side, …).
- Pending session persisted via SecureStore (§3.2) with
  Kotlin's payload shape (`DebridDeviceAuthorization` JSON,
  `encodeDefaults`); load filters `providerId` match and
  blank-trim like Kotlin's page loader; clear on success/
  expiry.
- Premiumize requires `CLIENT_ID` from config
  (`RUVIO_PREMIUMIZE_CLIENT_ID` env → `RuntimeConfigs`,
  TmdbConfig precedent). Blank → sign-in start returns a
  typed `Error` mirroring Kotlin's throw (no panic).
- Gate: device auth is Mutating-class but **exempt from the
  mutations flag** (Q2, resolved 2027-01-01): user-initiated
  sign-in is allowed without the flag; it never runs from
  background flows. See §3.3 gate semantics.

## 4. Proposed implementation steps

Each step: CI-verified (check + test + arm64 + parity as
applicable), totals read from CI, push to the phase branch.

1. **Token audit fixes** (§3.2): `authorization` classifier
   segment + sweep test; scrub pass (secure-before-delete,
   tombstone-safe, idempotent) wired into migration reruns;
   acceptance tests incl. kv token-substring scan. *No debrid
   runtime code lands before this.*
2. **Settings repository** (§3.4): per-field codec, SecureStore
   credential accessors by importer names, sync
   export/replace pure functions (Q4 stance), redacting
   snapshot handling. **Done** (`ruvio-debrid::settings`,
   496/0/0): includes pending-payload secure accessors, the
   local-only `allow_account_mutations` gate storage (default
   false), static sanitized errors, and deletion of the old
   whole-snapshot blob persistence. One-time startup scrub
   (§3.2) landed here with the app-open wiring test. Step-2
   acceptance check (2027-01-01): the deleted whole-snapshot blob
   (`debrid_settings`) was NOT covered by v1 (its key is not
   secret-classified), so a v2 scrub
   (`__ruvio_secret_kv_scrub_v2__`) extracts its `provider_api_keys`
   to profile-1 SecureStore keys (existing values win, tombstones
   delete-only) and deletes the blob, under its own marker so
   v1-completed installs are covered; profile deletion and
   account wipe now also clear debrid SecureStore keys + pending
   device-auth payloads.
3. **Provider clients, read-only surface** (§3.5): DTOs,
   validate/cache-check/info/cloud-list/link-mint endpoints,
   Torbox paging, token redaction. Executed-Kotlin DTO decode
   parity where pure. **Done** (`ruvio-debrid::clients`,
   526/0/0): `TorboxApiClient`/`PremiumizeApiClient`/
   `RealDebridApiClient` over the `HttpClient` trait
   (`request_raw`, redirects never followed), the 25-row
   `DEBRID_ENDPOINTS` inventory, typed/sanitized errors
   (401/403, 429+Retry-After, timeout, malformed; no URLs/bodies
   in errors, sentinel-leak tests), recorded-request read-only
   audit, and mutating stubs (`createTorrent`, `directdl`,
   `addMagnet`, `selectFiles`, `unrestrictLink`,
   `deleteTorrent(&CreatedTorrent)`) that refuse at the gate
   with zero HTTP when `allow_account_mutations` is off.
   Mutating flows themselves land in step 4.
4. **Resolver + availability + preparer** (§3.6) behind the
   §3.3 gate (mutating methods present but refusal-tested),
   including the `deleteTorrent` flow restriction and its
   request-recorder tests (§3.3). **Done**
   (`ruvio-debrid::resolver` + live gate in `clients`,
   550/0/0): the gate is a live `MutationGate` consulted before
   every mutating request (settings-backed, fail-closed), so
   mid-flow flips stop later stages including cleanup. Provider
   chains per `DebridProviderApis.kt` with the Kotlin taxonomy.
   Step-4 divergences by acceptance: RD ownership is established
   by a pre-add duplicate check (new read-only inventory row
   #26, `GET /torrents`) — pre-existing torrents are used but
   **never deleted** (Kotlin's finally-delete would remove a
   pre-existing torrent returned by `addMagnet`); add timeouts
   re-check duplicates and never blind-retry (Torbox cloud
   search, RD list, Premiumize list probe). Cleanup deletes a
   flow-created torrent exactly once on failure/cancellation.
   Cache (15-min TTL, injected clock, in-flight dedupe,
   forceRefresh) and the preparer (double gate, prioritization,
   6/min + 30/hr budget) ported; file selection inside chains
   used the shared picker until step 5's exact selectors.
   Acceptance corrections (553/0/0): a torrent found after an add
   timeout is **never** flow-owned (an external add of the same
   hash between the pre-check and the re-list is
   indistinguishable) and is never deleted; dropped-future
   cleanup runs on a watchdog armed synchronously at add time
   with the flow profile's own client (process death before the
   watchdog runs can still orphan the torrent — documented
   limit), and profile switches mid-flow keep using the captured
   profile's key for every request including cleanup.
5. **Pure helpers + presentation** (§3.7): selectors, magnet,
   encoding, formatter/templates/presentation; Kotlin-test
   mirrors + parity fixtures. **Done** (616/0/0):
   `file_selectors` ports `selectDebridFile` semantics-for-
   semantics (strict tiers incl. ampersand equivalence,
   extensionless release names, manual-lookaround episode
   pattern, hint-miss ⇒ null) and the resolver chains use them,
   with Kotlin-synthesized resolve metadata for local torrents;
   `template` ports the template engine (conditionals,
   transforms, byte/time formatting); `presentation` ports
   metadata facts, effective preferences (full
   `DebridStreamPreferences` now modeled in `ruvio-models` with
   Kotlin defaults/normalization), filtering/sorting/limits and
   group presentation; `formatter` ports values/rendering with
   Kotlin-exact default templates. TorBox file DTO gained
   `short_name`/`absolute_path`/`mimetype` + Kotlin `displayName()`;
   form encoding aligned to Kotlin `encodeFormValue`. Tests mirror
   the Kotlin commonTest suites — all five files exist under
   `composeApp/src/commonTest/kotlin/com/nuvio/app/features/debrid/`
   (no debrid scenarios run in the executed-Kotlin parity
   harness; §5 correction) — (`DebridFileSelectorTest`,
   `DebridFileSelectorReleaseTest`, `DebridMagnetBuilderTest`,
   `DebridStreamFormatterDefaultsTest`,
   `DebridStreamPresentationTest`).
6. **Device authorization** (§3.8): start/redeem/poll,
   pending-session SecureStore persistence, Premiumize
   client-id config. **Done** (628/0/0, `3ea4740`):
   `device_auth` ports the Kotlin provider layer — TorBox
   start/token and Premiumize `/token` form flows over an
   unauthenticated send path (auth-exempt, no `Authorization`
   header, never consults the mutations gate), Kotlin
   token-result mappings as-is (TorBox substring/status
   fallbacks; Premiumize OAuth error mapping), pending
   session JSON (`encodeDefaults` shape) in SecureStore only
   with provider-match + blank-trim load filtering, cleared
   on terminal outcomes, redeemed token stored via the
   provider API-key SecureStore setter. Premiumize client
   id from `RUVIO_PREMIUMIZE_CLIENT_ID` (trimmed); blank is
   the typed `MissingPremiumizeClientId` before any HTTP.
   Device codes/tokens never reach kv/logs/errors (redacted
   `Debug`, secret-stripped capped `Failed` messages). Tests
   mirror `TorboxDeviceAuthTest` + `PremiumizeDeviceAuthTest`
   (mocks only, gate-off exemption proven). RD stays
   `Unsupported` (no start endpoint, §3.8).
7. **Availability service** (§3.6): `LocalDebridService`
   checkCached/isCached + `LocalDebridAvailabilityService`
   over addon stream groups. **Done** (639/0/0): account
   selection via settings snapshot (`canResolvePlayableLinks`
   + active credential `LocalTorrentCacheCheck` capability —
   Real-Debrid active ⇒ total no-op, zero HTTP);
   hasPending/markChecking/annotate with FINAL-state rules
   (`Cached`/`NotCached` never re-checked on success;
   failure ⇒ `Unknown` overwriting even final states, as in
   Kotlin); TorBox alias resolution (batch exact → single-hash
   remap → per-hash re-fetch), mirroring
   `LocalDebridServiceTest`; Premiumize positional
   cached/filename/filesize (string filesizes parsed);
   `cacheCheckConfiguration` as `providerId:javaHashCode`
   (raw key never embedded). Item-returning client checks
   added (`check_cached_items`/`check_cache_items`); dead
   legacy `annotate_cache_status` removed. Read-only —
   mutations gate never consulted, no new mutating calls;
   tests mocks-only with mutations off throughout.
8. **Cloud sync-replace** (§3.4/Q4): export/replace semantics.
   **Done** (642/0/0): export structurally excludes API keys,
   pending payloads, and the mutations gate; replace is
   rollback-atomic (TMDB precedent — same crash-atomicity
   caveat as BL-5) and never reads, writes, or deletes
   SecureStore keys, including for empty payloads (proven
   against an always-failing SecureStore); hostile payloads
   cannot turn on `allow_account_mutations` (not a sync key;
   absent from kv and export); non-object payloads are
   rejected untouched. App wiring keeps debrid sync
   pull/push disabled (`DisabledAddonSyncTransport`; no
   debrid export/replace callers outside the repository) —
   real credential sync remains Phase 6 / RB-3.

   Post-Phase-5 steps 2–3: BL-5 fixed (sync-replace via a
   single storage transaction; crash tests reopen to complete
   old XOR new state, including through `RehydratingStore`
   over `JsonFileStore`). Step 3 on-device FFI smoke test
   done: `Cargo.lock` committed; FFI gained
   `ruvio_invoke_async`/`ruvio_cancel` plus `manifest_parse`,
   `kv_put`/`kv_get`, `smoke_delay` dispatch methods
   (host-tested, 647/0/0). `RuvioFfiSmokeTest` (androidTest
   only; JNA as a test-only dependency) runs on an x86_64
   emulator in CI (`.github/workflows/android-smoke.yml`;
   arm64-v8a is built and staged for real phones in the same
   run) and passed — library load, init over a filesDir
   config, ping, one manifest parse, one kv round trip,
   async completion + cancellation, error mapping. Debug
   variants use applicationId `com.nuviodebug.com`, so the
   instrumented package is discovered dynamically at
   runtime. Honest status: no app Kotlin calls Rust yet;
   the only Kotlin→Rust calls are in the smoke test.
   (CI note: the android-emulator-runner executes each
   script line in a fresh `sh -c`, so its script is one
   line.)
   Follow-up, same step: the hand-written C ABI + JNA were
   replaced by UniFFI 0.33.0 generated bindings
   (smoke-test-only port; app still unwired). All failures
   map to one typed `RuvioError` enum. The emulator spike
   proved abort-on-drop cancellation stops Rust work, so no
   `cancel(id)` channel was needed (BL-8). The C ABI was
   deleted only after the UniFFI smoke test passed on the
   emulator.

## 5. Executed-Kotlin comparison and secret handling

Correction (step-6 verification gate): unlike Phases 1–4,
the executed-Kotlin parity harness (`parity/harness/
ParityMain.kt`) contains **no debrid scenarios** — it runs no
verbatim Kotlin for file selectors, magnet building, URL
encoding, formatter/template engine, presentation
filter/sort, DTO decoding, or device-token result mapping.
The five Kotlin debrid unit-test suites exist under
`composeApp/src/commonTest/kotlin/com/nuvio/app/features/
debrid/` (`DebridFileSelectorTest`,
`DebridFileSelectorReleaseTest`, `DebridMagnetBuilderTest`,
`DebridStreamFormatterDefaultsTest`,
`DebridStreamPresentationTest`), plus `TorboxDeviceAuthTest`
and `PremiumizeDeviceAuthTest` for step 6; the Rust unit
tests mirror those Kotlin tests directly. No network in the
harness; no real tokens anywhere — sentinel API keys only,
and fixtures avoid requestdl URLs (or carry the sentinel
redacted form, TMDB `REDACTED` precedent). Rust behavior
tests use `MockHttpClient` canned responses in Kotlin shapes.

## 6. Open questions

- **Q1 Crate home.** Proposed: new `ruvio-debrid` crate
  (settings repository, clients, resolver, presentation),
  anticipating the existing `ruvio-models::debrid` comment.
  Alternative: fold into `ruvio-usenet` (Torbox usenet cloud
  overlaps). *Default: new crate.*
- ~~**Q2 Device-auth tier.**~~ **Resolved 2027-01-01:**
  user-initiated sign-in is allowed without the mutations
  flag (auth-exempt tier, §3.3).
- ~~**Q3 `unrestrict/link` (#24).**~~ **Resolved
  2027-01-01:** mutating (gated).
- ~~**Q4 Sync export of API keys.**~~ **Resolved
  2027-01-01:** exclude API keys from sync export; replace
  preserves local keys (TMDB precedent, documented
  divergence from Kotlin). Pushing stays Phase 6/RB-3.
- **Q5 Snapshot key population.** Proposed: in-memory
  snapshot carries keys (Kotlin parity) with redacting
  `Debug` and no whole-snapshot serialization (TMDB model
  precedent is structural absence — different because the
  TMDB model never had the field in Rust). Alternative:
  strip keys from the Rust snapshot and thread
  `api_key_for()` through pure helpers. *Default: populate
  in memory + redacted Debug.*
- **Q6 RealDebrid (#20–25).** Proposed: port fully despite
  `visibleInUi=false` (parity; already-imported keys keep
  working). *Default: port.*
