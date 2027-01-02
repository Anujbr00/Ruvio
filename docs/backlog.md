# Backlog

Items deferred past their natural phase, recorded at Phase 3
close (2027-01-01). Release blockers live in
`docs/release-blockers.md`; this file is for non-blocking
future work.

## BL-1 — Shuffle resume (`EpisodeShuffleRepository`)

- **What:** port the Kotlin shuffle feature so the resume
  prompt's shuffle branch becomes real (today Phase 3's
  resume prompt takes shuffle as a caller-supplied hint,
  `crates/ruvio-library/src/resume_prompt.rs:19`):
  - `features/shuffle/EpisodeShuffleRepository.kt` —
    `EpisodeShuffleProfile{available, shows}`, `readProfile`,
    `setAvailable`, `save(contentId, settings, profileId)`,
    per-profile persistence via `EpisodeShuffleStorage`
    (prefs file `episode_shuffle`, currently unmapped in
    `crates/ruvio-storage/src/migration.rs` `UNMAPPED_STORES`).
  - `features/shuffle/EpisodeShuffle.kt` — `EpisodeShuffle`
    session store (96-session LRU, per
    profile/content/surface/includeWatched key, picker-history
    inheritance, `clearSelection` on settings save).
  - `features/shuffle/RandomEpisodePicker.kt` — candidate
    filtering (released episodes only, `todayIsoDate`),
    watched/completed exclusion, unseen-first pool,
    last-picked avoidance.
  - `features/shuffle/ShuffleEpisodeState.kt` —
    `watchedShuffleEpisodes`, `shuffleEpisodeProgress`
    (max by `lastUpdatedEpochMs`), `shufflePrimaryAction`.
  - Importer mapping for `episode_shuffle` (its own step,
    same pattern as Phase 3 step 4 Q1-A).
- **Proposed phase:** **4.5 — after Phase 4 (TMDB + addons
  manager), before Phase 5 (Debrid)** in the build-plan order
  (`docs/Ruvio_build_plan_v3.md` §Phase order). Rationale: it
  needs only inputs Phase 4 finishes — `MetaVideo` lists from
  addon/TMDB metadata — plus Phase 3's watched/progress
  lookups and the `todayIsoDate` composition-root seam (Q2).
  No playback engine is needed for the repository/picker
  core; only the DETAIL/HOME/PLAYBACK surface wiring waits
  for the shell.
- **Risks / notes:**
  - `Random.Default` is nondeterministic: port behind an
    injected seeded RNG + injected clock, and mirror-test
    the deterministic parts (candidate pools, history,
    session keys) rather than exact picks.
  - Session state (shown ids, last picked, 96-cap eviction)
    is in-memory only in Kotlin — keep it non-persisted.
  - `episode_shuffle` stays unmapped (blocks migration
    completeness, G3) until its importer step lands.
- **Out of scope for BL-1:** `EpisodeShuffleSheet` /
  `ShuffleBadge` UI (shell phase).

## BL-2 — Addon event dispatcher (`AddonEventDispatcher`, Phase 4 Q5)

- **What:** port `features/addons/AddonEvents.kt` (approved
  deferral, Phase 4 Q5 default B): `AddonPlayerAction`
  (start/pause/stop), `AddonLibraryAction`
  (libraryAdd/libraryRemove/watched/unwatched),
  `AddonEventDispatcher` (`player`/`library`/`libraryVideos`
  with 100-id chunking, blank/server-id guards, per-addon
  delivery queues, 10 s timeout, failures swallowed),
  `hasEnabledAddonFor`. Pure helpers (`libraryVideoIdChunks`,
  `buildAddonEventUrl`) are parity-fixtured in Phase 4 step 6.
  **Status (2027-01-01):** the dispatcher itself was ported
  in Phase 4 step 6 anyway (`crates/ruvio-addons/src/events.rs`:
  per-addon queues, 100-id chunking, blank/server-id guards
  via `is_server_id`, 10 s timeout, failures swallowed,
  byte-exact URLs) — this entry now covers only the
  call-site wiring below. Kotlin call sites:
  `LibraryRepository.kt:378,484`, `WatchedRepository.kt:780,866`,
  `ExternalPlaybackProgress.kt:67`,
  `PlayerScreenRuntimePlaybackActions.kt:636-649`.
- **Proposed phase:** **playback/tracking phase after Phase 6**
  (Nuvio login and sync), when player progress hooks exist to
  emit `player` events and the Phase 3 library/watched mutation
  points can be wired to `library*` events.
- **Risks:** tracking addons remain silent until then (accepted
  in Q5); needs a `ServerItemRef` equivalent for the server-id
  guard and a per-addon queue/backpressure seam mirroring
  Kotlin's unlimited channels + 10 s send timeout.

## BL-3 — TMDB collection source resolver (Phase 4 Q6)

- **What:** port `features/collection/TmdbCollectionSourceResolver.kt`
  (720 lines; approved deferral, Phase 4 Q6 default B):
  `resolve` (list/collection/person-credits/company/network/
  discover), `importMetadata`, `searchCompanies`/
  `searchCollections`/`searchKeywords`, `genres`,
  `parseTmdbId`, `presets`, sort mappings, `toPreview`
  mappings. Uses `TmdbSettingsRepository.effectiveApiKey()` +
  `buildTmdbUrl` from Phase 4 steps 2–3.
- **Proposed phase:** **Phase 6 (Nuvio login and sync),
  collections workstream** — collection *sync*
  (`CollectionSyncService`) is sync-phase work, and the
  resolver's sources are collection-owned; Phase 4's
  entity-browse API covers the shared TMDB surface meanwhile.
  Pull forward only if collections browsing lands earlier.
- **Risks:** TMDB-sourced collections (lists, companies,
  networks, person filmographies as collections) unavailable
  until then; search query preparation must follow the Q3
  condition (trim-only caller prep + raw-join URL building,
  no key in logs/errors).

## BL-4 — TMDB API key orphaned on profile deletion / account wipe

- **What:** the SecureStore entry `tmdb_api_key_<pid>` is
  cleared **nowhere** on profile deletion or account wipe.
  Kotlin `ProfileRepository.deleteProfile`
  (`ProfileRepository.kt:342`) removes only the pin-cache
  payload and server/usenet profile data (plus the remote
  `sync_delete_profile_data` RPC); Kotlin's
  `LocalAccountDataCleaner` has no TMDB entry at all. Rust
  mirrors this: `ruvio-profiles::delete_profile_data` is
  remote-RPC only, and `LocalAccountDataCleaner::wipe`
  (`ruvio-storage`, wired in `ruvio-app`) wipes kv prefixes
  including `settings_` — clearing the sibling
  `settings_tmdb_*_<pid>` keys for every profile — but takes
  only a `KeyValueStore`, so the SecureStore key survives.
  (Found in the Phase 4 step 3 pre-check, 2027-01-01.)
- **Proposed phase:** **profiles phase** (when profile
  deletion is wired in the shell): decide Kotlin-parity
  orphaning vs deliberate clearing (a deviation needs
  approval), then `SecureStore::clear_all(["tmdb_api_key_<pid>"])`
  at both deletion points.
- **Decision (2027-01-01, user):** clear deliberately, as a
  documented divergence from Kotlin. Implemented in Phase 4
  step 4 pre-step: `ruvio_storage::clear_tmdb_api_key` called
  from `delete_profile_data` (after the remote delete) and
  from the account-wipe hook for every profile index
  (`LocalAccountDataCleaner::wipe_tmdb_api_keys`). Tests pin
  profile-scoped clearing and reused-id-starts-empty.
- **Risks:** a deleted profile's personal TMDB key persists
  on the device indefinitely; a future profile reusing the
  same index would inherit it (wrong account's key).

## BL-5 — TMDB sync replace is rollback-atomic, not crash-atomic

- **What:** `TmdbSettingsRepository::replace_from_sync_payload`
  (Phase 4 steps 2–3) snapshots the 13 sync keys and restores
  them on a *runtime* write failure, but a process crash
  between the removes and the rewrites leaves partial state
  (keys removed, new values not yet written; defaults apply
  on next load). There is no journal/intent record, and
  `KeyValueStore` has no multi-key transaction or rename.
  (Kotlin's Android actual applies one SharedPreferences
  editor transaction — in-memory atomic, disk-async; iOS
  removes then sets individually, also non-atomic.)
- **Proposed phase:** **sync phase** (Phase 6, with RB-3):
  when sync wiring lands, decide whether replace needs a
  write-ahead intent entry (store pending payload, apply,
  clear intent; replay on load) or a storage-level
  transaction API. Until then the rollback covers the
  realistic single-write-failure case only.
- **Risks:** crash mid-replace silently drops synced settings
  to defaults (including other devices' later writes being
  needed to restore); low severity — settings only, no user
  content — but non-atomicity should be a conscious sync-phase
  decision, not an accident.

- **Decision/fix (2027-01-01, Phase 5 step-2 follow-up):**
  fixed via a storage transaction. `KeyValueStore::transact`
  (removals+puts) added with atomic overrides — MemoryStore
  (single lock batch), JsonFileStore (single lock + one
  temp+rename flush, in-memory restore on flush error),
  SqliteStore (one SQL transaction), RehydratingStore
  (secret extraction as in `put`, then one inner transaction;
  put keys exempt from removal tombstones). Both the TMDB
  and debrid `replace_from_sync_payload` applies now run as a
  single transaction (repository rollback retained for
  sequential-default backends). Crash tests interrupt the
  write (simulated process death), reopen the JsonFileStore,
  and assert the complete old or complete new state in both
  repositories; SecureStore and the debrid mutations gate are
  untouched. Remaining caveat: third-party/test
  `KeyValueStore` impls using the sequential default remain
  rollback-atomic only, not crash-atomic.

## BL-6 — Brief stale-read window after a TMDB API key change (UI phase)

- **What:** Phase 4 step 8 wired key-change invalidation as
  two injected callbacks on `TmdbSettingsRepository`. The
  details-cache clear is synchronous (`TmdbClient::clear_caches`
  through the app-held slot), and the `KeyStamp` guards make
  pre-change TMDB cache entries unreachable the moment the
  secure-store key changes — no stale TMDB reads (requests
  already in flight still complete with old-key data and are
  stamp-dropped from the caches, which is inherent). The
  CW-enrichment clear, however, is a synchronous `Fn` over an
  async cache: the app wiring spawns `clear_all(activeProfile)`
  fire-and-forget (`Handle::try_current().spawn`,
  `crates/ruvio-app/src/lib.rs` `tmdb_settings_repo`). Between
  `set_api_key` returning and the spawned clear landing,
  continue-watching enrichment snapshots fetched under the old
  key remain readable (decode cache + persisted payload).
  Edge case: if `set_api_key` is called with no current tokio
  runtime, the spawn is skipped and the snapshots are not
  cleared at all — stale artwork persists until the next
  save/invalidate for that scope. A repository built without
  the injected callbacks (library-only use) likewise skips
  both clears (TMDB caches stay stamp-protected regardless).
  (Recorded at Phase 4 step 8 acceptance, 2027-01-01.)
- **Proposed phase:** **UI/settings phase** — when the TMDB
  settings screen first wires `set_api_key`: (1) call it from
  an async context and await
  `ContinueWatchingEnrichmentCache::clear_all(pid)` explicitly
  after a changed-key write (or convert the callbacks to
  async); (2) consider surfacing the changed/unchanged result
  from `set_api_key` so the caller can sequence the await;
  (3) no other call-site work — snapshots are regenerable
  derived data and refresh on next resolution.
- **Risks:** cosmetic stale continue-watching artwork briefly
  after a key change; in the no-runtime edge, stale snapshots
  survive restarts until overwritten. No wrong-key *fetches*
  occur: the effective key always resolves per request.
- **Decision/fix (2027-01-01, Phase 4 close follow-up):**
  fixed in full — the invalidation callbacks are now async
  (`MetadataInvalidationCallback` in `ruvio-metadata`), and
  `set_api_key` awaits both clears before returning, so
  neither the brief stale-read window nor the no-runtime
  drop exists. Regression tests drive `set_api_key` with no
  tokio runtime current (noop-waker poll loop, plain
  `#[test]`) at both the repository level and the app-wiring
  level (seeded CW snapshot must be gone after the call).

## BL-7 — Availability failure overwrites final cache states with Unknown (Kotlin parity quirk)

- **What:** `LocalDebridAvailabilityService.annotateCachedAvailability`
  (Kotlin) marks every eligible hashed stream `UNKNOWN` when
  the cache check fails — its failure branch has no
  final-state guard, so a transient check failure overwrites
  previously known `CACHED`/`NOT_CACHED` badges (name/size
  included), even though the success branch carefully skips
  final states. Ported bug-compatibly in Phase 5 step 7
  (`availability.rs`, test-pinned:
  `torbox_annotate_failure_marks_unknown_even_final`).
  (Recorded at Phase 5 step 7 acceptance, 2027-01-01.)
- **Proposed phase:** **UI/streams phase** — when availability
  badges first wire to real stream rows, decide consciously:
  keep Kotlin parity (current), or accept the divergence of
  preserving final states on check failure (arguably what the
  success branch intended). If Kotlin fixes upstream, follow.
- **Risks:** low — `UNKNOWN` is non-final, so the next
  successful check re-annotates; worst case is badges flicker
  to unknown after a transient provider error.

## BL-8 — UniFFI 0.33 Kotlin async cancel does not drop the Rust future promptly (upstream #3009)

- **What:** UniFFI 0.33.0's generated Kotlin async helper
  (`uniffiRustCallAsync`) uses `suspendCancellableCoroutine`
  without wiring `invokeOnCancellation` to the FFI cancel
  function, so a cancelled coroutine's Rust future is freed
  only when it next completes and resumes; a result that
  completes in the same instant as cancellation can leak its
  already-lowered buffer (mozilla/uniffi-rs#3009). The
  `ruvio-ffi` async export wraps the spawned Tokio task in an
  abort-on-drop guard. Emulator spike (2027-01-01): cancelling
  a Kotlin coroutine awaiting a 6s `smoke_delay` stopped the
  Rust work promptly (completion marker never written), so
  the guard alone suffices and no explicit `cancel(id)`
  channel was added. Recorded at UniFFI adoption
  (post-Phase-5 step 3 follow-up); spike-proven same day.
- **Proposed phase:** UniFFI bump — re-check #3009 and the
  generated cancellation wiring on every version bump; drop
  workarounds only when upstream propagates coroutine
  cancellation promptly.
- **Risks:** low — worst case is one leaked result buffer per
  cancel/completion race, plus Rust work running to
  completion after the Kotlin caller stopped waiting.
